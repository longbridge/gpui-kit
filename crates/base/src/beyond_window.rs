//! Popup layers that extend past their window.
//!
//! With GPUI Fast, a `deferred` layer can be shown beyond its window where the
//! platform can draw there; its input, focus and accessibility stay the
//! window's. The default engine cannot, and the layer stays in the window.
//!
//! An application that must keep its popups inside their windows turns this
//! off with [`set_popups_beyond_window`].

use gpui::{App, Bounds, Deferred, Global, Pixels, Window};

struct PopupsBeyondWindow(bool);

impl Global for PopupsBeyondWindow {}

/// Whether menus, popovers, tooltips and other anchored popups may extend past
/// their window. `true` unless the application turned it off.
///
/// This is the application's choice, not whether the popups can: only GPUI
/// Fast shows them beyond a window, and only on platforms that support it.
pub fn popups_beyond_window(cx: &App) -> bool {
    cx.try_global::<PopupsBeyondWindow>()
        .is_none_or(|setting| setting.0)
}

/// Sets whether anchored popups may extend past their window, for the whole
/// application, and redraws its windows. With `false` they are placed and drawn
/// inside the window, as with the default GPUI backend.
pub fn set_popups_beyond_window(enabled: bool, cx: &mut App) {
    if popups_beyond_window(cx) == enabled {
        return;
    }
    cx.set_global(PopupsBeyondWindow(enabled));
    cx.refresh_windows();
}

/// Lets a popup layer extend past its window.
pub(crate) trait ExtendBeyondWindow {
    /// Shows the layer beyond its window where the engine and platform can
    /// and the application allows it, in the window elsewhere.
    fn extend_beyond_window(self, cx: &App) -> Self;
}

impl ExtendBeyondWindow for Deferred {
    #[cfg(feature = "gpui-fast")]
    fn extend_beyond_window(self, cx: &App) -> Self {
        if popups_beyond_window(cx) {
            self.beyond_window()
        } else {
            self
        }
    }

    #[cfg(not(feature = "gpui-fast"))]
    fn extend_beyond_window(self, _: &App) -> Self {
        self
    }
}

/// While a layer shown beyond its window prepaints: the area it may be placed
/// in, in window coordinates. `None` for a layer in the window.
#[cfg(feature = "gpui-fast")]
pub(crate) fn beyond_window_area(window: &Window) -> Option<Bounds<Pixels>> {
    window.beyond_window_area()
}

/// While a layer shown beyond its window prepaints: the area it may be placed
/// in, in window coordinates. `None` for a layer in the window.
#[cfg(not(feature = "gpui-fast"))]
pub(crate) fn beyond_window_area(_: &Window) -> Option<Bounds<Pixels>> {
    None
}
