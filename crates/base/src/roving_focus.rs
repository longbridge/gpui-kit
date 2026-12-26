//! The arrow keys of a group of items that is a single tab stop.

use gpui::{App, Axis, Keystroke};

use crate::LayoutDirection;

/// The move a key asks for.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    Next,
    Previous,
    First,
    Last,
}

impl Step {
    /// The step a key asks for in a group that runs along `axis`: Left and
    /// Right, or Up and Down, and Home and End in both. Left and Right swap in
    /// a right-to-left layout. A key with a modifier asks for nothing.
    pub(crate) fn from_keystroke(axis: Axis, keystroke: &Keystroke, cx: &App) -> Option<Self> {
        if keystroke.modifiers.modified() {
            return None;
        }
        let rtl = LayoutDirection::global(cx).is_rtl();
        Some(match (axis, keystroke.key.as_str()) {
            (Axis::Horizontal, "left") if rtl => Self::Next,
            (Axis::Horizontal, "left") => Self::Previous,
            (Axis::Horizontal, "right") if rtl => Self::Previous,
            (Axis::Horizontal, "right") => Self::Next,
            (Axis::Vertical, "up") => Self::Previous,
            (Axis::Vertical, "down") => Self::Next,
            (_, "home") => Self::First,
            (_, "end") => Self::Last,
            _ => return None,
        })
    }

    /// The enabled item of `len` this step reaches from `current`, wrapping at
    /// either end.
    pub(crate) fn target(
        self,
        current: usize,
        len: usize,
        is_enabled: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let enabled = |ix: &usize| is_enabled(*ix);
        match self {
            Self::First => (0..len).find(enabled),
            Self::Last => (0..len).rev().find(enabled),
            Self::Next => (current + 1..len).chain(0..=current).find(enabled),
            Self::Previous => (0..current).rev().chain((current..len).rev()).find(enabled),
        }
    }
}
