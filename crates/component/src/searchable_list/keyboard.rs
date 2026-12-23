use gpui::{App, KeyBinding, actions};

actions!(searchable_list, [LeaveMenu]);

/// Bind Tab and Shift-Tab in the pickers that open a searchable list.
///
/// An open list holds the focus, but it is drawn over the window and so comes
/// last in the tab order: moving on from it would wrap around the window. The
/// picker closes the list and focuses its trigger, then propagates the action,
/// so whatever else is bound to the key moves the focus on from the trigger.
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", LeaveMenu, Some("Select")),
        KeyBinding::new("shift-tab", LeaveMenu, Some("Select")),
        KeyBinding::new("tab", LeaveMenu, Some("Combobox")),
        KeyBinding::new("shift-tab", LeaveMenu, Some("Combobox")),
    ]);
}
