//! Common actions shared by keyboard-driven GPUI controls.

use gpui::{Action, App, KeyDownEvent, Window, actions};
use serde::Deserialize;

#[derive(Clone, Action, PartialEq, Eq, Deserialize)]
#[action(namespace = ui, no_json)]
pub struct Confirm {
    /// Whether the confirmation uses the secondary action.
    pub secondary: bool,
}

actions!(
    ui,
    [
        Cancel,
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        SelectFirst,
        SelectLast,
        SelectPrevColumn,
        SelectNextColumn,
        SelectPageUp,
        SelectPageDown,
        ExtendSelectionUp,
        ExtendSelectionDown,
        ExtendSelectionLeft,
        ExtendSelectionRight,
        ExtendSelectionToFirst,
        ExtendSelectionToLast,
        ExtendSelectionPageUp,
        ExtendSelectionPageDown
    ]
);

/// Key-down listener that keeps an unmodified Enter for the element it is on,
/// such as a control GPUI clicks when Enter is released.
///
/// Preventing the default tells an enclosing host that falls back to its own
/// Enter action, such as a dialog's confirm, to leave the key alone.
pub(crate) fn claim_enter(event: &KeyDownEvent, window: &mut Window, _: &mut App) {
    if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
        window.prevent_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_keeps_its_secondary_payload() {
        assert!(Confirm { secondary: true }.secondary);
        assert!(!Confirm { secondary: false }.secondary);
    }
}
