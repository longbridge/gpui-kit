//! When the driver starts, decided from build facts and environment values.
use crate::{Pixels, Size, px, size};
use std::path::PathBuf;

pub(crate) const MODE_VARIABLE: &str = "GPUI_KIT_DRIVER";
pub(crate) const FOREGROUND_VARIABLE: &str = "GPUI_KIT_DRIVER_FOREGROUND";
pub(crate) const SIZE_VARIABLE: &str = "GPUI_KIT_DRIVER_SIZE";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    /// Reads a script from standard input and quits when it ends.
    Stdin,
    /// Serves connections on a Unix domain socket until `quit`.
    Socket(PathBuf),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Launch {
    Disabled,
    /// Requested, but refused because this is not a debug build.
    Refused,
    Invalid(String),
    Start(Transport),
}

/// All three conditions must hold: the `driver` feature, a debug build, and
/// `GPUI_KIT_DRIVER` naming a transport.
pub(crate) fn launch(feature: bool, debug: bool, mode: Option<&str>) -> Launch {
    let Some(mode) = mode.map(str::trim).filter(|mode| !mode.is_empty()) else {
        return Launch::Disabled;
    };
    if !feature {
        return Launch::Disabled;
    }
    if !debug {
        return Launch::Refused;
    }
    match mode.split_once(':') {
        None if mode == "stdin" => Launch::Start(Transport::Stdin),
        Some(("socket", path)) if !path.is_empty() => {
            Launch::Start(Transport::Socket(PathBuf::from(path)))
        }
        _ => Launch::Invalid(format!(
            "{MODE_VARIABLE} must be `stdin` or `socket:<path>`, not {mode:?}"
        )),
    }
}

/// Parses `1200x800` as logical pixels.
pub(crate) fn parse_size(value: &str) -> Option<Size<Pixels>> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let width: f32 = width.trim().parse().ok()?;
    let height: f32 = height.trim().parse().ok()?;
    (width.is_finite() && height.is_finite() && width >= 1. && height >= 1.)
        .then(|| size(px(width), px(height)))
}

pub(crate) fn is_set(value: Option<&str>) -> bool {
    value.is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_only_with_feature_debug_and_mode() {
        let stdin = Launch::Start(Transport::Stdin);
        let socket = Launch::Start(Transport::Socket("/tmp/app.sock".into()));
        for feature in [false, true] {
            for debug in [false, true] {
                for (mode, started) in [
                    (None, None),
                    (Some(""), None),
                    (Some("stdin"), Some(&stdin)),
                    (Some(" stdin "), Some(&stdin)),
                    (Some("socket:/tmp/app.sock"), Some(&socket)),
                ] {
                    let expected = match started {
                        None => &Launch::Disabled,
                        Some(_) if !feature => &Launch::Disabled,
                        Some(_) if !debug => &Launch::Refused,
                        Some(started) => started,
                    };
                    assert_eq!(
                        &launch(feature, debug, mode),
                        expected,
                        "feature={feature} debug={debug} mode={mode:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_unknown_modes_only_when_it_would_start() {
        for mode in ["socket:", "socket", "pipe", "stdin:x"] {
            assert!(matches!(launch(true, true, Some(mode)), Launch::Invalid(_)));
            assert_eq!(launch(true, false, Some(mode)), Launch::Refused);
            assert_eq!(launch(false, true, Some(mode)), Launch::Disabled);
        }
    }

    #[test]
    fn parses_window_sizes() {
        assert_eq!(parse_size("1200x800"), Some(size(px(1200.), px(800.))));
        assert_eq!(parse_size(" 640 X 480.5 "), Some(size(px(640.), px(480.5))));
        for invalid in ["", "1200", "0x10", "x800", "axb", "-5x5", "infx1"] {
            assert_eq!(parse_size(invalid), None, "{invalid}");
        }
        assert!(is_set(Some("1")));
        assert!(!is_set(Some("0")));
        assert!(!is_set(None));
    }
}
