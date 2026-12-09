//! The line protocol: one command per line; a line starting with `#` is a comment.
use crate::{Modifiers, MouseButton, Pixels, Point, Size, point, px, size};
use std::{fmt, path::PathBuf, time::Duration};

const MAX_CLICK_COUNT: usize = 8;
const DEFAULT_DRAG_STEPS: usize = 8;
const MAX_DRAG_STEPS: usize = 500;
const MAX_FRAMES: usize = 600;
const MAX_WAIT: Duration = Duration::from_secs(600);
const MAX_FPS: u32 = 120;

/// Matches observed elements by their identity and accessibility properties.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Selector {
    pub(crate) id: Option<String>,
    pub(crate) label: Option<String>,
    /// Lowercase, without separators: `checkbox` matches `Role::CheckBox`.
    pub(crate) role: Option<String>,
    pub(crate) within: Option<String>,
    /// Zero-based, in the order elements are listed.
    pub(crate) nth: Option<usize>,
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if let Some(role) = &self.role {
            parts.push(format!("role:{role}"));
        }
        if let Some(label) = &self.label {
            parts.push(format!("label:{label:?}"));
        }
        if let Some(id) = &self.id {
            parts.push(format!("id:{id:?}"));
        }
        if let Some(within) = &self.within {
            parts.push(format!("within={within:?}"));
        }
        if let Some(nth) = self.nth {
            parts.push(format!("nth={nth}"));
        }
        f.write_str(&parts.join(" "))
    }
}

pub(crate) fn normalize_role(role: &str) -> String {
    role.chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// Window-local logical pixels from the top-left corner.
    Position(Point<Pixels>),
    Element(Selector),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollUnit {
    Line,
    Pixel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Appearance {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoFormat {
    Mp4,
    Gif,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    Windows,
    Target(String),
    Find(Selector),
    Move(Target),
    Click {
        target: Target,
        button: MouseButton,
        count: usize,
        modifiers: Option<Modifiers>,
    },
    Down {
        target: Target,
        button: MouseButton,
        modifiers: Option<Modifiers>,
    },
    Up {
        target: Target,
        button: MouseButton,
        modifiers: Option<Modifiers>,
    },
    Drag {
        from: Target,
        to: Target,
        steps: usize,
        modifiers: Option<Modifiers>,
        /// Spreads the moves over this long instead of sending them at once.
        duration: Option<Duration>,
    },
    Scroll {
        target: Target,
        delta: Point<f32>,
        unit: ScrollUnit,
    },
    Key(Vec<String>),
    Type {
        text: String,
        /// Pause between characters, so typing can be watched.
        delay: Option<Duration>,
    },
    Wait(Duration),
    Frame(usize),
    Screenshot(PathBuf),
    RecordStart {
        path: PathBuf,
        format: VideoFormat,
        fps: u32,
    },
    RecordStop,
    Resize(Size<Pixels>),
    Appearance(Appearance),
    Foreground(bool),
    Quit,
}

impl Command {
    /// Whether the command acts on the target window as user input.
    pub(crate) fn is_input(&self) -> bool {
        matches!(
            self,
            Command::Move(_)
                | Command::Click { .. }
                | Command::Down { .. }
                | Command::Up { .. }
                | Command::Drag { .. }
                | Command::Scroll { .. }
                | Command::Key(_)
                | Command::Type { .. }
        )
    }
}

/// Whether a protocol line carries no command.
pub(crate) fn is_blank(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// Parses one line. Returns `None` for blank and comment lines.
pub(crate) fn parse_line(line: &str) -> Option<Result<Command, String>> {
    if is_blank(line) {
        return None;
    }
    let line = line.trim_matches(|c: char| c.is_whitespace());
    let (name, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(name, rest)| (name, rest.trim_start()));
    if name == "type" {
        return Some(parse_type(rest));
    }
    Some(tokenize(rest).and_then(|tokens| parse_command(name, &tokens)))
}

/// `type [delay=<ms>] <text>`: an optional delay, then the rest of the line.
fn parse_type(rest: &str) -> Result<Command, String> {
    let (delay, rest) = match rest.strip_prefix("delay=") {
        Some(after) => {
            let (ms, text) = after
                .split_once(char::is_whitespace)
                .map_or((after, ""), |(ms, text)| (ms, text.trim_start()));
            (Some(parse_duration(ms, "delay")?), text)
        }
        None => (None, rest),
    };
    Ok(Command::Type {
        text: parse_text(rest)?,
        delay,
    })
}

fn parse_text(rest: &str) -> Result<String, String> {
    if rest.is_empty() {
        return Err("type needs text".into());
    }
    if rest.starts_with(['"', '\'']) {
        if let Ok(tokens) = tokenize(rest) {
            if let [text] = tokens.as_slice() {
                return Ok(text.clone());
            }
        }
    }
    Ok(rest.to_string())
}

/// Splits on whitespace. Single and double quotes group text anywhere in a
/// token, so `label:"Save as"` is one token; double quotes accept `\"`, `\\`,
/// `\n` and `\t`.
pub(crate) fn tokenize(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => current.push('\n'),
                            Some('t') => current.push('\t'),
                            Some(other) => current.push(other),
                            None => return Err("unterminated quote".into()),
                        },
                        Some(other) => current.push(other),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            '\'' => {
                in_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(other) => current.push(other),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            c => {
                in_token = true;
                current.push(c);
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

struct Tokens<'a> {
    tokens: &'a [String],
    ix: usize,
}

impl<'a> Tokens<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.ix).map(String::as_str)
    }
    fn peek_at(&self, offset: usize) -> Option<&'a str> {
        self.tokens.get(self.ix + offset).map(String::as_str)
    }
    fn next(&mut self) -> Option<&'a str> {
        let token = self.peek();
        self.ix += token.is_some() as usize;
        token
    }
    fn expect(&mut self, what: &str) -> Result<&'a str, String> {
        self.next().ok_or_else(|| format!("missing {what}"))
    }
    fn finish(&self) -> Result<(), String> {
        match self.peek() {
            Some(token) => Err(format!("unexpected argument {token:?}")),
            None => Ok(()),
        }
    }
}

fn parse_command(name: &str, tokens: &[String]) -> Result<Command, String> {
    let mut tokens = Tokens { tokens, ix: 0 };
    let command = match name {
        "windows" => Command::Windows,
        "target" => Command::Target(tokens.expect("window id or title")?.to_string()),
        "find" => {
            let selector = parse_selector(&mut tokens)?
                .ok_or("find needs a selector such as role:button or label:Save")?;
            Command::Find(selector)
        }
        "move" => Command::Move(parse_target(&mut tokens)?),
        "click" => {
            let target = parse_target(&mut tokens)?;
            let options = parse_pointer_options(&mut tokens, true, false)?;
            Command::Click {
                target,
                button: options.button,
                count: options.count,
                modifiers: options.modifiers,
            }
        }
        "down" | "up" => {
            let target = parse_target(&mut tokens)?;
            let options = parse_pointer_options(&mut tokens, false, false)?;
            if name == "down" {
                Command::Down {
                    target,
                    button: options.button,
                    modifiers: options.modifiers,
                }
            } else {
                Command::Up {
                    target,
                    button: options.button,
                    modifiers: options.modifiers,
                }
            }
        }
        "drag" => {
            let from = parse_target(&mut tokens)?;
            if tokens.peek() == Some("to") {
                tokens.next();
            }
            let to = parse_target(&mut tokens)?;
            let options = parse_pointer_options(&mut tokens, false, true)?;
            // A paced drag moves about once per frame unless told otherwise.
            let steps = options.steps.unwrap_or_else(|| {
                options.duration.map_or(DEFAULT_DRAG_STEPS, |duration| {
                    ((duration.as_millis() / 16) as usize).clamp(DEFAULT_DRAG_STEPS, MAX_DRAG_STEPS)
                })
            });
            Command::Drag {
                from,
                to,
                steps,
                modifiers: options.modifiers,
                duration: options.duration,
            }
        }
        "scroll" => {
            let target = parse_target(&mut tokens)?;
            let dx = parse_number(tokens.expect("dx")?)?;
            let dy = parse_number(tokens.expect("dy")?)?;
            let unit = match tokens.peek() {
                Some("line") | Some("lines") => {
                    tokens.next();
                    ScrollUnit::Line
                }
                Some("pixel") | Some("pixels") => {
                    tokens.next();
                    ScrollUnit::Pixel
                }
                _ => ScrollUnit::Pixel,
            };
            Command::Scroll {
                target,
                delta: point(dx, dy),
                unit,
            }
        }
        "key" => {
            let mut keys = Vec::new();
            while let Some(key) = tokens.next() {
                keys.push(key.to_string());
            }
            if keys.is_empty() {
                return Err("key needs a keystroke such as secondary-a or enter".into());
            }
            Command::Key(keys)
        }
        "wait" => Command::Wait(parse_duration(tokens.expect("milliseconds")?, "wait")?),
        "frame" => {
            let count = match tokens.next() {
                Some(count) => parse_count(count, MAX_FRAMES, "frame count")?,
                None => 1,
            };
            Command::Frame(count)
        }
        "screenshot" => {
            let path = PathBuf::from(tokens.expect("file path")?);
            if !has_extension(&path, "png") {
                return Err("screenshot writes PNG; use a .png path".into());
            }
            Command::Screenshot(path)
        }
        "record" => match tokens.expect("start or stop")? {
            "start" => {
                let path = PathBuf::from(tokens.expect("file path")?);
                let format = if has_extension(&path, "mp4") {
                    VideoFormat::Mp4
                } else if has_extension(&path, "gif") {
                    VideoFormat::Gif
                } else {
                    return Err("record writes .mp4 or .gif".into());
                };
                let mut fps = 30;
                while let Some(option) = tokens.next() {
                    match option.split_once('=') {
                        Some(("fps", value)) => {
                            fps = parse_count(value, MAX_FPS as usize, "fps")? as u32
                        }
                        _ => return Err(format!("unknown option {option:?}")),
                    }
                }
                Command::RecordStart { path, format, fps }
            }
            "stop" => Command::RecordStop,
            other => return Err(format!("record expects start or stop, not {other:?}")),
        },
        "resize" => {
            let width = parse_number(tokens.expect("width")?)?;
            let height = parse_number(tokens.expect("height")?)?;
            if width < 1. || height < 1. {
                return Err("window size must be positive".into());
            }
            Command::Resize(size(px(width), px(height)))
        }
        "appearance" => match tokens.expect("light or dark")? {
            "light" => Command::Appearance(Appearance::Light),
            "dark" => Command::Appearance(Appearance::Dark),
            other => return Err(format!("appearance expects light or dark, not {other:?}")),
        },
        "foreground" => match tokens.expect("on or off")? {
            "on" => Command::Foreground(true),
            "off" => Command::Foreground(false),
            other => return Err(format!("foreground expects on or off, not {other:?}")),
        },
        "quit" => Command::Quit,
        other => return Err(format!("unknown command {other:?}")),
    };
    tokens.finish()?;
    Ok(command)
}

fn has_extension(path: &std::path::Path, extension: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

fn parse_number(token: &str) -> Result<f32, String> {
    token
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("invalid number {token:?}"))
}

/// Milliseconds, up to [`MAX_WAIT`].
fn parse_duration(ms: &str, what: &str) -> Result<Duration, String> {
    let ms: u64 = ms
        .parse()
        .map_err(|_| format!("invalid milliseconds {ms:?}"))?;
    let duration = Duration::from_millis(ms);
    if duration > MAX_WAIT {
        return Err(format!("{what} is limited to {}s", MAX_WAIT.as_secs()));
    }
    Ok(duration)
}

fn is_number(token: Option<&str>) -> bool {
    token.is_some_and(|t| t.parse::<f32>().is_ok_and(f32::is_finite))
}

fn parse_count(token: &str, max: usize, what: &str) -> Result<usize, String> {
    match token.parse::<usize>() {
        Ok(n) if (1..=max).contains(&n) => Ok(n),
        _ => Err(format!("{what} must be between 1 and {max}, not {token:?}")),
    }
}

/// A coordinate pair, or a run of selector terms. A term repeating one already
/// seen starts the next target, so `drag id:a id:b` names two elements.
fn parse_target(tokens: &mut Tokens) -> Result<Target, String> {
    if is_number(tokens.peek()) && is_number(tokens.peek_at(1)) {
        let x = parse_number(tokens.next().unwrap())?;
        let y = parse_number(tokens.next().unwrap())?;
        return Ok(Target::Position(point(px(x), px(y))));
    }
    parse_selector(tokens)?.map(Target::Element).ok_or_else(|| {
        let found = tokens
            .peek()
            .map_or("nothing".to_string(), |t| format!("{t:?}"));
        format!("expected a target (`x y` or a selector such as id:save), found {found}")
    })
}

fn parse_selector(tokens: &mut Tokens) -> Result<Option<Selector>, String> {
    let mut selector = Selector::default();
    let mut any = false;
    while let Some(token) = tokens.peek() {
        let (slot, value) = if let Some(value) = token.strip_prefix("id:") {
            (&mut selector.id, value)
        } else if let Some(value) = token.strip_prefix("label:") {
            (&mut selector.label, value)
        } else if let Some(value) = token.strip_prefix("role:") {
            (&mut selector.role, value)
        } else if let Some(value) = token.strip_prefix("within=") {
            (&mut selector.within, value)
        } else if let Some(value) = token.strip_prefix("nth=") {
            if selector.nth.is_some() {
                break;
            }
            let nth = value
                .parse()
                .map_err(|_| format!("nth must be a zero-based index, not {value:?}"))?;
            selector.nth = Some(nth);
            any = true;
            tokens.next();
            continue;
        } else {
            break;
        };
        if slot.is_some() {
            break;
        }
        if value.is_empty() {
            return Err(format!("empty selector term {token:?}"));
        }
        *slot = Some(value.to_string());
        any = true;
        tokens.next();
    }
    if let Some(role) = &mut selector.role {
        *role = normalize_role(role);
    }
    if any && selector.id.is_none() && selector.label.is_none() && selector.role.is_none() {
        return Err("a selector needs id:, label: or role:".into());
    }
    Ok(any.then_some(selector))
}

struct PointerOptions {
    button: MouseButton,
    count: usize,
    steps: Option<usize>,
    duration: Option<Duration>,
    modifiers: Option<Modifiers>,
}

fn parse_pointer_options(
    tokens: &mut Tokens,
    allow_count: bool,
    allow_steps: bool,
) -> Result<PointerOptions, String> {
    let mut options = PointerOptions {
        button: MouseButton::Left,
        count: 1,
        steps: None,
        duration: None,
        modifiers: None,
    };
    while let Some(token) = tokens.next() {
        match token.split_once('=') {
            None if !allow_steps => {
                options.button = match token {
                    "left" => MouseButton::Left,
                    "right" => MouseButton::Right,
                    "middle" => MouseButton::Middle,
                    _ => return Err(format!("unknown option {token:?}")),
                }
            }
            Some(("count", value)) if allow_count => {
                options.count = parse_count(value, MAX_CLICK_COUNT, "count")?
            }
            Some(("steps", value)) if allow_steps => {
                options.steps = Some(parse_count(value, MAX_DRAG_STEPS, "steps")?)
            }
            Some(("duration", value)) if allow_steps => {
                options.duration = Some(parse_duration(value, "duration")?)
            }
            Some(("mods", value)) => options.modifiers = Some(parse_modifiers(value)?),
            _ => return Err(format!("unknown option {token:?}")),
        }
    }
    Ok(options)
}

/// Parses `cmd,shift`; `none` is the empty set.
pub(crate) fn parse_modifiers(value: &str) -> Result<Modifiers, String> {
    let mut modifiers = Modifiers::default();
    for name in value.split([',', '+']).filter(|n| !n.is_empty()) {
        match name.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "win" | "platform" | "meta" => modifiers.platform = true,
            "ctrl" | "control" => modifiers.control = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "fn" | "function" => modifiers.function = true,
            "none" => {}
            other => return Err(format!("unknown modifier {other:?}")),
        }
    }
    Ok(modifiers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Command {
        parse_line(line).expect("a command").expect("valid")
    }

    fn error(line: &str) -> String {
        parse_line(line).expect("a command").expect_err("invalid")
    }

    fn element(f: impl FnOnce(&mut Selector)) -> Target {
        let mut selector = Selector::default();
        f(&mut selector);
        Target::Element(selector)
    }

    #[test]
    fn blank_and_comment_lines_carry_no_command() {
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("   \t"), None);
        assert_eq!(parse_line("# click id:save"), None);
        assert_eq!(parse_line("   # indented"), None);
    }

    #[test]
    fn tokenizer_groups_quotes_inside_tokens() {
        assert_eq!(
            tokenize(r#"label:"Save as" role:button 'a b' "x\"y\\z" "#).unwrap(),
            vec!["label:Save as", "role:button", "a b", r#"x"y\z"#]
        );
        assert_eq!(tokenize(r#""""#).unwrap(), vec![""]);
        assert_eq!(tokenize(r#"label:"a"#), Err("unterminated quote".into()));
    }

    #[test]
    fn selectors_accept_unicode_colons_and_quotes() {
        assert_eq!(
            parse("click label:保存"),
            Command::Click {
                target: element(|s| s.label = Some("保存".into())),
                button: MouseButton::Left,
                count: 1,
                modifiers: None,
            }
        );
        assert_eq!(
            parse(r#"find label:"Time: 12:00 🕛" role:Static-Text nth=2 within=toolbar"#),
            Command::Find(Selector {
                label: Some("Time: 12:00 🕛".into()),
                role: Some("statictext".into()),
                nth: Some(2),
                within: Some("toolbar".into()),
                ..Default::default()
            })
        );
        assert_eq!(
            parse("find id:a:b"),
            Command::Find(Selector {
                id: Some("a:b".into()),
                ..Default::default()
            })
        );
        assert!(error("find nth=1").contains("needs id:, label: or role:"));
        assert!(error("find label:").contains("empty selector term"));
        assert!(error("find nth=x id:a").contains("zero-based"));
    }

    #[test]
    fn click_options_and_coordinates() {
        assert_eq!(
            parse("click 10.5 -3 right count=2 mods=cmd,shift"),
            Command::Click {
                target: Target::Position(point(px(10.5), px(-3.))),
                button: MouseButton::Right,
                count: 2,
                modifiers: Some(Modifiers {
                    platform: true,
                    shift: true,
                    ..Default::default()
                }),
            }
        );
        assert!(error("click id:a count=0").contains("count must be between"));
        assert!(error("click id:a sideways").contains("unknown option"));
        assert!(error("click").contains("expected a target"));
        assert!(error("click 10").contains("expected a target"));
        assert!(error("click id:a mods=hyper").contains("unknown modifier"));
        assert!(error("down id:a count=2").contains("unknown option"));
    }

    #[test]
    fn drag_splits_targets_on_repeated_terms() {
        assert_eq!(
            parse("drag id:a id:b steps=3"),
            Command::Drag {
                from: element(|s| s.id = Some("a".into())),
                to: element(|s| s.id = Some("b".into())),
                steps: 3,
                modifiers: None,
                duration: None,
            }
        );
        assert_eq!(
            parse("drag role:slider label:Volume 300 40 mods=alt"),
            Command::Drag {
                from: element(|s| {
                    s.role = Some("slider".into());
                    s.label = Some("Volume".into());
                }),
                to: Target::Position(point(px(300.), px(40.))),
                steps: 8,
                modifiers: Some(Modifiers {
                    alt: true,
                    ..Default::default()
                }),
                duration: None,
            }
        );
        assert_eq!(
            parse("drag 1 2 to id:b"),
            Command::Drag {
                from: Target::Position(point(px(1.), px(2.))),
                to: element(|s| s.id = Some("b".into())),
                steps: 8,
                modifiers: None,
                duration: None,
            }
        );
        assert_eq!(
            parse("drag id:a id:b duration=800"),
            Command::Drag {
                from: element(|s| s.id = Some("a".into())),
                to: element(|s| s.id = Some("b".into())),
                steps: 50,
                modifiers: None,
                duration: Some(Duration::from_millis(800)),
            }
        );
        assert_eq!(
            parse("drag id:a id:b steps=4 duration=800"),
            Command::Drag {
                from: element(|s| s.id = Some("a".into())),
                to: element(|s| s.id = Some("b".into())),
                steps: 4,
                modifiers: None,
                duration: Some(Duration::from_millis(800)),
            }
        );
        assert!(error("drag id:a id:b duration=soon").contains("invalid milliseconds"));
        assert!(error("drag id:a").contains("expected a target"));
        assert!(error("drag id:a id:b right").contains("unknown option"));
    }

    #[test]
    fn scroll_reads_deltas_after_the_target() {
        assert_eq!(
            parse("scroll 100 200 0 -40"),
            Command::Scroll {
                target: Target::Position(point(px(100.), px(200.))),
                delta: point(0., -40.),
                unit: ScrollUnit::Pixel,
            }
        );
        assert_eq!(
            parse("scroll id:list 0 3 line"),
            Command::Scroll {
                target: element(|s| s.id = Some("list".into())),
                delta: point(0., 3.),
                unit: ScrollUnit::Line,
            }
        );
        assert!(error("scroll id:list 0").contains("missing dy"));
    }

    #[test]
    fn type_keeps_the_rest_of_the_line() {
        let typed = |text: &str, delay: Option<u64>| Command::Type {
            text: text.into(),
            delay: delay.map(Duration::from_millis),
        };
        assert_eq!(
            parse("type 你好, world: 😀"),
            typed("你好, world: 😀", None)
        );
        assert_eq!(parse(r#"type "  padded\n""#), typed("  padded\n", None));
        assert_eq!(parse(r#"type "a" b"#), typed(r#""a" b"#, None));
        assert_eq!(
            parse("type # not a comment"),
            typed("# not a comment", None)
        );
        assert_eq!(parse("type delay=80 你好 👋"), typed("你好 👋", Some(80)));
        assert_eq!(parse(r#"type delay=0 " x""#), typed(" x", Some(0)));
        assert_eq!(parse(r#"type "delay=80""#), typed("delay=80", None));
        assert!(error("type").contains("needs text"));
        assert!(error("type delay=80").contains("needs text"));
        assert!(error("type delay=fast hi").contains("invalid milliseconds"));
    }

    #[test]
    fn other_commands() {
        assert_eq!(parse("windows"), Command::Windows);
        assert!(error("target 设置 窗口").contains("unexpected argument"));
        assert_eq!(
            parse(r#"target "设置 窗口""#),
            Command::Target("设置 窗口".into())
        );
        assert_eq!(
            parse("key secondary-shift-p enter"),
            Command::Key(vec!["secondary-shift-p".into(), "enter".into()])
        );
        assert_eq!(parse("wait 250"), Command::Wait(Duration::from_millis(250)));
        assert_eq!(parse("frame"), Command::Frame(1));
        assert_eq!(parse("frame 3"), Command::Frame(3));
        assert_eq!(
            parse("screenshot 'out dir/a.PNG'"),
            Command::Screenshot("out dir/a.PNG".into())
        );
        assert_eq!(
            parse("record start a.gif fps=12"),
            Command::RecordStart {
                path: "a.gif".into(),
                format: VideoFormat::Gif,
                fps: 12,
            }
        );
        assert_eq!(parse("record stop"), Command::RecordStop);
        assert_eq!(
            parse("resize 1200 800"),
            Command::Resize(size(px(1200.), px(800.)))
        );
        assert_eq!(
            parse("appearance dark"),
            Command::Appearance(Appearance::Dark)
        );
        assert_eq!(parse("foreground on"), Command::Foreground(true));
        assert_eq!(parse("quit"), Command::Quit);
        assert!(error("screenshot a.jpg").contains("PNG"));
        assert!(error("record start a.avi").contains(".mp4 or .gif"));
        assert!(error("record start a.mp4 fps=0").contains("fps"));
        assert!(error("wait soon").contains("invalid milliseconds"));
        assert!(error("resize 0 10").contains("positive"));
        assert!(error("quit now").contains("unexpected argument"));
        assert!(error("explode").contains("unknown command"));
    }
}
