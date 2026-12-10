//! Executes commands against the application's windows on the main thread.
use super::{
    command::{Appearance, Command, ScrollUnit, Selector, Target, VideoFormat, parse_line},
    pointer::{ClickCounter, drag_path, modifier_change},
    reply::{Reply, element_json, error_line, role_name},
};
use crate::{
    AnyWindowHandle, App, AppContext as _, InputEvent, Keystroke, Modifiers, MouseButton, Pixels,
    Point, ScrollDelta, ScrollEvent, Window, WindowId, point, px,
    test::{
        TestQueryExt, TestWindowExt, change_modifiers, mouse_down, mouse_up, move_pointer,
        press_key, type_character,
    },
};
use gpui_base::test_support::{self as observation, ElementSnapshot};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

thread_local! {
    static DENIED: RefCell<HashSet<WindowId>> = RefCell::new(HashSet::new());
}

pub(crate) fn deny(window: WindowId) {
    DENIED.with(|denied| denied.borrow_mut().insert(window));
}

fn is_denied(window: WindowId) -> bool {
    DENIED.with(|denied| denied.borrow().contains(&window))
}

/// Work the caller completes after a command has run, before replying.
pub(crate) enum After {
    None,
    /// Let the window present the frame the command produced.
    Settle(AnyWindowHandle),
    Frames(AnyWindowHandle, usize),
    Wait(AnyWindowHandle, Duration),
    Record {
        window: AnyWindowHandle,
        path: PathBuf,
        format: VideoFormat,
        fps: u32,
    },
    RecordStop,
    Foreground(bool),
    Quit,
    /// Run `steps` one at a time, `interval` apart, then reply.
    Paced {
        window: AnyWindowHandle,
        interval: Duration,
        steps: Vec<Command>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// Pointing at the element is enough (hover, scroll, drop).
    Point,
    /// The element must accept activation.
    Activate,
}

/// The driver's state for one application: its windows, the target window,
/// and pointer state that spans commands.
///
/// The running driver owns one. Integration tests create their own and run
/// protocol lines against test windows with [`Session::execute`].
#[doc(hidden)]
#[derive(Default)]
pub struct Session {
    windows: Vec<AnyWindowHandle>,
    target: Option<WindowId>,
    clicks: ClickCounter,
    held: Option<MouseButton>,
    restore_modifiers: Option<Modifiers>,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `window` available to `windows` and `target`; the first one added
    /// is the default target.
    pub fn add_window(&mut self, window: AnyWindowHandle) {
        if !self.windows.contains(&window) {
            self.windows.push(window);
        }
    }

    /// Runs one protocol line synchronously and returns its JSON reply, or
    /// `None` for a blank or comment line. Frames are completed in place of
    /// waiting for the platform; `record` and `foreground` need the running driver.
    pub fn execute(&mut self, line: &str, cx: &mut App) -> Option<String> {
        let command = match parse_line(line)? {
            Ok(command) => command,
            Err(error) => return Some(error_line(&error)),
        };
        Some(match self.run(command, cx) {
            Err(error) => error_line(&error),
            Ok((reply, after)) => match after {
                After::None => reply.to_line(),
                After::Settle(window) | After::Wait(window, _) => {
                    pump(window, 1, cx);
                    reply.to_line()
                }
                After::Frames(window, frames) => {
                    pump(window, frames, cx);
                    reply.to_line()
                }
                After::Quit => {
                    cx.quit();
                    reply.to_line()
                }
                After::Paced { window, steps, .. } => {
                    for step in steps {
                        if let Err(error) = self.run(step, cx) {
                            return Some(error_line(&error));
                        }
                        pump(window, 1, cx);
                    }
                    reply.to_line()
                }
                After::Record { .. } | After::RecordStop | After::Foreground(_) => {
                    error_line("this command needs the running driver")
                }
            },
        })
    }

    pub(crate) fn run(&mut self, command: Command, cx: &mut App) -> Result<(Reply, After), String> {
        match command {
            Command::Windows => self.list_windows(cx).map(|reply| (reply, After::None)),
            Command::Target(name) => self
                .select_window(&name, cx)
                .map(|reply| (reply, After::None)),
            Command::Wait(duration) => {
                let window = self.target_window(cx)?;
                Ok((Reply::ok(), After::Wait(window, duration)))
            }
            Command::Frame(frames) => {
                let window = self.target_window(cx)?;
                Ok((Reply::ok(), After::Frames(window, frames)))
            }
            Command::RecordStart { path, format, fps } => {
                let window = self.target_window(cx)?;
                Ok((
                    Reply::ok(),
                    After::Record {
                        window,
                        path,
                        format,
                        fps,
                    },
                ))
            }
            Command::RecordStop => Ok((Reply::ok(), After::RecordStop)),
            Command::Foreground(on) => Ok((Reply::ok(), After::Foreground(on))),
            Command::Quit => Ok((Reply::ok(), After::Quit)),
            Command::Type {
                text,
                delay: Some(interval),
            } => {
                let window = self.input_window(cx)?;
                let reply = Reply::ok().with("characters", text.chars().count());
                let steps = text
                    .chars()
                    .map(|character| Command::Type {
                        text: character.to_string(),
                        delay: None,
                    })
                    .collect();
                Ok((
                    reply,
                    After::Paced {
                        window,
                        interval,
                        steps,
                    },
                ))
            }
            Command::Drag {
                from,
                to,
                steps,
                modifiers,
                duration: Some(duration),
            } => {
                let window = self.input_window(cx)?;
                let (from, to) = cx
                    .update_window(window, |_, window, cx| {
                        window.render_frame(cx);
                        Ok::<_, String>((
                            locate(window, &from, Purpose::Activate)?,
                            locate(window, &to, Purpose::Point)?,
                        ))
                    })
                    .map_err(|_| closed_error())??;
                let button = MouseButton::Left;
                let paced = std::iter::once(Command::Down {
                    target: Target::Position(from),
                    button,
                    modifiers,
                })
                .chain(
                    drag_path(from, to, steps)
                        .into_iter()
                        .map(|position| Command::Move(Target::Position(position))),
                )
                .chain(std::iter::once(Command::Up {
                    target: Target::Position(to),
                    button,
                    modifiers,
                }))
                .collect();
                Ok((
                    Reply::ok()
                        .with("from", point_json(from))
                        .with("to", point_json(to)),
                    After::Paced {
                        window,
                        interval: duration / (steps as u32 + 1),
                        steps: paced,
                    },
                ))
            }
            command => {
                let window = if command.is_input() {
                    self.input_window(cx)?
                } else {
                    self.target_window(cx)?
                };
                let settle = !matches!(command, Command::Find(_) | Command::Screenshot(_));
                let reply = cx
                    .update_window(window, |_, window, cx| self.apply(command, window, cx))
                    .map_err(|_| closed_error())??;
                Ok((
                    reply,
                    if settle {
                        After::Settle(window)
                    } else {
                        After::None
                    },
                ))
            }
        }
    }

    fn live_windows(&mut self, cx: &App) -> Vec<AnyWindowHandle> {
        let open: HashSet<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
        self.windows
            .retain(|window| open.contains(&window.window_id()));
        self.windows.clone()
    }

    /// The target window, when it accepts driver input.
    fn input_window(&mut self, cx: &App) -> Result<AnyWindowHandle, String> {
        let window = self.target_window(cx)?;
        if is_denied(window.window_id()) {
            return Err(format!(
                "window {} denies driver input",
                window.window_id().as_u64()
            ));
        }
        Ok(window)
    }

    pub(crate) fn target_window(&mut self, cx: &App) -> Result<AnyWindowHandle, String> {
        let windows = self.live_windows(cx);
        match self.target {
            Some(id) => windows
                .into_iter()
                .find(|window| window.window_id() == id)
                .ok_or_else(closed_error),
            None => windows
                .first()
                .copied()
                .ok_or_else(|| "no window is open".to_string()),
        }
    }

    fn list_windows(&mut self, cx: &mut App) -> Result<Reply, String> {
        let target = self.target_window(cx).ok();
        let mut windows = Vec::new();
        for handle in self.live_windows(cx) {
            let Ok(entry) = cx.update_window(handle, |_, window, _| {
                let size = window.viewport_size();
                serde_json::json!({
                    "id": handle.window_id().as_u64(),
                    "title": window.window_title(),
                    "width": f32::from(size.width),
                    "height": f32::from(size.height),
                    "visible": window.is_visible(),
                    "denied": is_denied(handle.window_id()),
                    "target": Some(handle) == target,
                })
            }) else {
                continue;
            };
            windows.push(entry);
        }
        Ok(Reply::ok().with("windows", windows))
    }

    fn select_window(&mut self, name: &str, cx: &mut App) -> Result<Reply, String> {
        let windows = self.live_windows(cx);
        let by_id = name.parse::<u64>().ok().and_then(|id| {
            windows
                .iter()
                .find(|window| window.window_id().as_u64() == id)
                .copied()
        });
        let window = match by_id {
            Some(window) => window,
            None => {
                let titled: Vec<_> = windows
                    .iter()
                    .copied()
                    .filter(|&handle| {
                        cx.update_window(handle, |_, window, _| window.window_title() == name)
                            .unwrap_or(false)
                    })
                    .collect();
                match titled.as_slice() {
                    [window] => *window,
                    [] => return Err(format!("no window has the id or title {name:?}")),
                    _ => {
                        return Err(format!(
                            "{} windows have the title {name:?}; use an id",
                            titled.len()
                        ));
                    }
                }
            }
        };
        self.target = Some(window.window_id());
        Ok(Reply::ok().with("id", window.window_id().as_u64()))
    }

    fn apply(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Reply, String> {
        match command {
            Command::Find(selector) => {
                window.render_frame(cx);
                let elements: Vec<Value> =
                    select(window, &selector).iter().map(element_json).collect();
                Ok(Reply::ok()
                    .with("count", elements.len())
                    .with("elements", elements))
            }
            Command::Move(target) => {
                window.render_frame(cx);
                let position = locate(window, &target, Purpose::Point)?;
                move_pointer(window, position, self.held, window.modifiers(), cx);
                Ok(position_reply(position))
            }
            Command::Click {
                target,
                button,
                count,
                modifiers,
            } => {
                window.render_frame(cx);
                let position = locate(window, &target, Purpose::Activate)?;
                let previous = window.modifiers();
                if let Some(modifiers) = modifiers {
                    set_modifiers(window, modifiers, cx);
                }
                let modifiers = window.modifiers();
                move_pointer(window, position, None, modifiers, cx);
                let mut clicks = 0;
                for _ in 0..count {
                    clicks = self
                        .clicks
                        .press(button, position, cx.background_executor().now());
                    mouse_down(window, position, button, clicks, modifiers, cx);
                    mouse_up(window, position, button, clicks, modifiers, cx);
                }
                set_modifiers(window, previous, cx);
                Ok(position_reply(position).with("clicks", clicks))
            }
            Command::Down {
                target,
                button,
                modifiers,
            } => {
                window.render_frame(cx);
                let position = locate(window, &target, Purpose::Activate)?;
                if let Some(modifiers) = modifiers {
                    self.restore_modifiers.get_or_insert(window.modifiers());
                    set_modifiers(window, modifiers, cx);
                }
                let modifiers = window.modifiers();
                move_pointer(window, position, self.held, modifiers, cx);
                let clicks = self
                    .clicks
                    .press(button, position, cx.background_executor().now());
                mouse_down(window, position, button, clicks, modifiers, cx);
                self.held = Some(button);
                Ok(position_reply(position).with("clicks", clicks))
            }
            Command::Up {
                target,
                button,
                modifiers,
            } => {
                window.render_frame(cx);
                let position = locate(window, &target, Purpose::Point)?;
                if let Some(modifiers) = modifiers {
                    self.restore_modifiers.get_or_insert(window.modifiers());
                    set_modifiers(window, modifiers, cx);
                }
                let modifiers = window.modifiers();
                if window.mouse_position() != position {
                    move_pointer(window, position, self.held, modifiers, cx);
                }
                let clicks = self.clicks.count(button);
                mouse_up(window, position, button, clicks, modifiers, cx);
                self.held = None;
                if let Some(previous) = self.restore_modifiers.take() {
                    set_modifiers(window, previous, cx);
                }
                Ok(position_reply(position).with("clicks", clicks))
            }
            Command::Drag {
                from,
                to,
                steps,
                modifiers,
                duration: _,
            } => {
                window.render_frame(cx);
                let from = locate(window, &from, Purpose::Activate)?;
                let to = locate(window, &to, Purpose::Point)?;
                let previous = window.modifiers();
                if let Some(modifiers) = modifiers {
                    set_modifiers(window, modifiers, cx);
                }
                let modifiers = window.modifiers();
                move_pointer(window, from, None, modifiers, cx);
                let clicks =
                    self.clicks
                        .press(MouseButton::Left, from, cx.background_executor().now());
                mouse_down(window, from, MouseButton::Left, clicks, modifiers, cx);
                for position in drag_path(from, to, steps) {
                    move_pointer(window, position, Some(MouseButton::Left), modifiers, cx);
                }
                mouse_up(window, to, MouseButton::Left, clicks, modifiers, cx);
                set_modifiers(window, previous, cx);
                Ok(Reply::ok()
                    .with("from", point_json(from))
                    .with("to", point_json(to)))
            }
            Command::Scroll {
                target,
                delta,
                unit,
            } => {
                window.render_frame(cx);
                let position = locate(window, &target, Purpose::Point)?;
                move_pointer(window, position, self.held, window.modifiers(), cx);
                let delta = match unit {
                    ScrollUnit::Line => ScrollDelta::Lines(delta),
                    ScrollUnit::Pixel => ScrollDelta::Pixels(point(px(delta.x), px(delta.y))),
                };
                window.dispatch_event(
                    ScrollEvent {
                        position,
                        delta,
                        modifiers: window.modifiers(),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                Ok(position_reply(position))
            }
            Command::Key(keys) => {
                let os = cx.platform_info().os;
                let keystrokes = keys
                    .iter()
                    .map(|key| {
                        Keystroke::parse_with_os(key, os)
                            .map_err(|error| format!("invalid keystroke {key:?}: {error}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                for keystroke in keystrokes {
                    window.render_frame(cx);
                    press_key(window, keystroke, cx);
                    window.render_frame(cx);
                }
                Ok(Reply::ok())
            }
            Command::Type { text, delay: _ } => {
                window.render_frame(cx);
                let os = cx.platform_info().os;
                for character in text.chars() {
                    let control = match character {
                        '\n' => Some("enter"),
                        '\t' => Some("tab"),
                        '\r' => continue,
                        _ => None,
                    };
                    match control {
                        Some(key) => {
                            let keystroke = Keystroke::parse_with_os(key, os)
                                .map_err(|error| format!("invalid keystroke {key:?}: {error}"))?;
                            press_key(window, keystroke, cx);
                            window.render_frame(cx);
                        }
                        None => type_character(window, character, cx)
                            .map_err(|error| format!("cannot type {character:?}: {error}"))?,
                    }
                }
                Ok(Reply::ok().with("characters", text.chars().count()))
            }
            Command::Screenshot(path) => {
                window.render_frame(cx);
                let image = window
                    .render_to_image()
                    .map_err(|error| format!("screenshot failed: {error:#}"))?;
                create_parent(&path)?;
                image
                    .save(&path)
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
                Ok(Reply::ok()
                    .with("path", path.display().to_string())
                    .with("width", image.width())
                    .with("height", image.height())
                    .with("scale", window.scale_factor()))
            }
            Command::Resize(size) => {
                window.resize(size);
                window.refresh();
                Ok(Reply::ok()
                    .with("width", f32::from(size.width))
                    .with("height", f32::from(size.height)))
            }
            Command::Appearance(appearance) => change_appearance(appearance, window, cx),
            Command::Windows
            | Command::Target(_)
            | Command::Wait(_)
            | Command::Frame(_)
            | Command::RecordStart { .. }
            | Command::RecordStop
            | Command::Foreground(_)
            | Command::Quit => unreachable!("handled before entering a window"),
        }
    }
}

fn closed_error() -> String {
    "the target window has closed; list them with `windows` and choose one with `target`".into()
}

/// Delivers next-frame callbacks and completes a frame, as a platform frame would.
pub(crate) fn pump_window(window: &mut Window, cx: &mut App) {
    window.simulate_next_frame(cx);
    window.render_frame(cx);
}

fn pump(window: AnyWindowHandle, frames: usize, cx: &mut App) {
    cx.update_window(window, |_, window, cx| {
        for _ in 0..frames {
            pump_window(window, cx);
        }
    })
    .ok();
}

fn set_modifiers(window: &mut Window, modifiers: Modifiers, cx: &mut App) {
    if let Some(modifiers) = modifier_change(window.modifiers(), modifiers) {
        change_modifiers(window, modifiers, cx);
    }
}

#[cfg(feature = "component")]
fn change_appearance(
    appearance: Appearance,
    window: &mut Window,
    cx: &mut App,
) -> Result<Reply, String> {
    use gpui_component::{Theme, ThemeMode};
    let (mode, name) = match appearance {
        Appearance::Light => (ThemeMode::Light, "light"),
        Appearance::Dark => (ThemeMode::Dark, "dark"),
    };
    Theme::change(mode, Some(window), cx);
    window.refresh();
    Ok(Reply::ok().with("appearance", name))
}

#[cfg(not(feature = "component"))]
fn change_appearance(_: Appearance, _: &mut Window, _: &mut App) -> Result<Reply, String> {
    Err("appearance needs the `component` feature, which owns the theme".into())
}

fn create_parent(path: &Path) -> Result<(), String> {
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display())),
        None => Ok(()),
    }
}

fn point_json(position: Point<Pixels>) -> Value {
    serde_json::json!({"x": f32::from(position.x), "y": f32::from(position.y)})
}

fn position_reply(position: Point<Pixels>) -> Reply {
    Reply::ok()
        .with("x", f32::from(position.x))
        .with("y", f32::from(position.y))
}

fn matches(element: &ElementSnapshot, selector: &Selector) -> bool {
    let path = element.path();
    selector
        .id
        .as_ref()
        .is_none_or(|id| path.last().is_some_and(|last| last.to_string() == *id))
        && selector
            .label
            .as_deref()
            .is_none_or(|label| element.label() == Some(label))
        && selector
            .role
            .as_ref()
            .is_none_or(|role| element.role().is_some_and(|r| role_name(r) == *role))
        && selector.within.as_ref().is_none_or(|within| {
            path[..path.len().saturating_sub(1)]
                .iter()
                .any(|ancestor| ancestor.to_string() == *within)
        })
}

/// Observed elements with the semantics an id query reports: a component
/// whose native editor owns its role and value reads them from that owner,
/// and the owner itself is left out so the component is found once.
fn observed(window: &Window) -> Vec<ElementSnapshot> {
    let resolved: Vec<(ElementSnapshot, bool)> = window
        .elements()
        .into_iter()
        .map(|element| {
            let Some((id, scope)) = element.path().split_last() else {
                return (element, false);
            };
            // Resolving panics when the owner was not painted this frame.
            let owned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observation::find_all(window, scope, id)
                    .into_iter()
                    .find(|owned| owned.path() == element.path())
            }))
            .ok()
            .flatten()
            .filter(|owned| !same_semantics(owned, &element));
            match owned {
                Some(owned) => (owned, true),
                None => (element, false),
            }
        })
        .collect();
    let owners: Vec<&ElementSnapshot> = resolved
        .iter()
        .filter(|(_, delegated)| *delegated)
        .map(|(element, _)| element)
        .collect();
    let is_owner = |element: &ElementSnapshot| {
        owners.iter().any(|frame| {
            element.path().len() > frame.path().len()
                && element.path().starts_with(frame.path())
                && same_semantics(frame, element)
        })
    };
    resolved
        .iter()
        .filter(|(element, _)| !is_owner(element))
        .map(|(element, _)| element.clone())
        .collect()
}

fn same_semantics(a: &ElementSnapshot, b: &ElementSnapshot) -> bool {
    a.role() == b.role()
        && a.label() == b.label()
        && a.value() == b.value()
        && a.checked() == b.checked()
        && a.selected() == b.selected()
        && a.expanded() == b.expanded()
        && a.disabled() == b.disabled()
}

/// Matching elements from the last completed frame, top to bottom then left to right.
fn select(window: &Window, selector: &Selector) -> Vec<ElementSnapshot> {
    let matched = observed(window)
        .into_iter()
        .filter(|element| matches(element, selector));
    match selector.nth {
        Some(nth) => matched.skip(nth).take(1).collect(),
        None => matched.collect(),
    }
}

fn resolve(window: &Window, selector: &Selector) -> Result<ElementSnapshot, String> {
    let all = select(
        window,
        &Selector {
            nth: None,
            ..selector.clone()
        },
    );
    if let Some(nth) = selector.nth {
        let count = all.len();
        return all.into_iter().nth(nth).ok_or_else(|| {
            format!("{selector}: nth={nth} is out of range; {count} elements match")
        });
    }
    match all.len() {
        0 => Err(format!(
            "no element matches {selector}; visible labels: {}",
            visible_labels(window)
        )),
        1 => Ok(all.into_iter().next().unwrap()),
        count => {
            let mut visible: Vec<_> = all
                .iter()
                .filter(|element| element.visible())
                .cloned()
                .collect();
            if visible.len() == 1 {
                return Ok(visible.pop().unwrap());
            }
            let paths: Vec<String> = all
                .iter()
                .map(|element| {
                    element
                        .path()
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .collect();
            Err(format!(
                "{count} elements match {selector}; add role:, within= or nth=. Paths: {}",
                paths.join(", ")
            ))
        }
    }
}

fn visible_labels(window: &Window) -> String {
    let mut labels: Vec<String> = Vec::new();
    for element in observed(window) {
        if let Some(label) = element.label().filter(|_| element.visible()) {
            if !labels.iter().any(|seen| seen == label) {
                labels.push(label.to_string());
            }
        }
    }
    if labels.is_empty() {
        return "none".into();
    }
    let more = labels.len() > 20;
    let mut listed: Vec<String> = labels
        .iter()
        .take(20)
        .map(|label| format!("{label:?}"))
        .collect();
    if more {
        listed.push("…".into());
    }
    listed.join(", ")
}

fn locate(window: &Window, target: &Target, purpose: Purpose) -> Result<Point<Pixels>, String> {
    let viewport = window.viewport_size();
    let inside = |position: Point<Pixels>| {
        position.x >= px(0.)
            && position.y >= px(0.)
            && position.x < viewport.width
            && position.y < viewport.height
    };
    match target {
        Target::Position(position) => {
            if inside(*position) {
                Ok(*position)
            } else {
                Err(format!(
                    "({}, {}) is outside the window ({} × {})",
                    f32::from(position.x),
                    f32::from(position.y),
                    f32::from(viewport.width),
                    f32::from(viewport.height)
                ))
            }
        }
        Target::Element(selector) => {
            let element = resolve(window, selector)?;
            if !element.visible() {
                return Err(format!("{selector} is not visible"));
            }
            if purpose == Purpose::Activate && element.disabled() == Some(true) {
                return Err(format!("{selector} is disabled"));
            }
            let center = element.bounds().center();
            if !inside(center) {
                return Err(format!("{selector} is outside the window"));
            }
            Ok(center)
        }
    }
}
