use gpui::{App, FocusHandle, KeyBinding, Window, actions};

actions!(searchable_list, [LeaveMenu, LeaveMenuPrev]);

/// Bind Tab and Shift-Tab in the pickers that open a searchable list.
///
/// An open list holds the focus, but it is drawn over the window and so comes
/// last in the tab order: moving on from it would wrap around the window. The
/// picker closes the list and focuses its trigger, then propagates the action,
/// so whatever else is bound to the key moves the focus on from the trigger.
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", LeaveMenu, Some("Select")),
        KeyBinding::new("shift-tab", LeaveMenuPrev, Some("Select")),
        KeyBinding::new("tab", LeaveMenu, Some("Combobox")),
        KeyBinding::new("shift-tab", LeaveMenuPrev, Some("Combobox")),
    ]);
}

/// Focus the trigger of a picker that Tab or Shift-Tab closes, or the last tab
/// stop of its popup when the way on from the trigger leads through the popup.
///
/// The tab order is that of the last frame, which still has the popup's tab
/// stops, such as a search input or a button in a footer. Whatever moves the
/// focus on for the key then takes one step, which has to end outside of them.
pub(crate) fn focus_to_leave(
    trigger: &FocusHandle,
    popup: &FocusHandle,
    advance: fn(&mut Window, &mut App),
    window: &mut Window,
    cx: &mut App,
) {
    trigger.focus(window, cx);

    let trap = gpui_base::active_focus_trap(window, cx);
    let mut leave_from = None;
    let mut visited = Vec::new();
    loop {
        advance(window, cx);
        let focused = window.focused(cx);
        if visited.contains(&focused) {
            break;
        }
        if popup.contains_focused(window, cx) {
            leave_from = focused.clone();
        } else if trap
            .as_ref()
            .is_none_or(|trap| trap.contains_focused(window, cx))
        {
            break;
        }
        visited.push(focused);
    }

    let Some(leave_from) = leave_from else {
        trigger.focus(window, cx);
        return;
    };
    leave_from.focus(window, cx);

    // Nothing has to move the focus on: an application may bind the key itself.
    let trigger = trigger.clone();
    let popup = popup.clone();
    window.defer(cx, move |window, cx| {
        if popup.contains_focused(window, cx) {
            trigger.focus(window, cx);
        }
    });
}
