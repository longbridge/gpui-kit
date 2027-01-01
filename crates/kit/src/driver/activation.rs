//! Keeps a driven application from taking focus.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::application;
#[cfg(windows)]
pub(crate) use windows::set_background;

/// While in the background the application cannot be activated, so
/// `cx.activate(true)` and `window.activate_window()` neither raise it nor
/// take keyboard focus from the application the user is working in.
///
/// Leaving the background restores the policy the application had when it
/// last entered it, so an accessory application does not gain a Dock icon;
/// it changes nothing if the application never entered it.
#[cfg(target_os = "macos")]
pub(crate) fn set_background(background: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use std::cell::Cell;

    thread_local! {
        static RESTORE: Cell<Option<NSApplicationActivationPolicy>> = const { Cell::new(None) };
    }

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    if background {
        let current = app.activationPolicy();
        if current != NSApplicationActivationPolicy::Prohibited {
            RESTORE.with(|restore| restore.set(Some(current)));
        }
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    } else if let Some(policy) = RESTORE.with(Cell::get) {
        app.setActivationPolicy(policy);
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn set_background(_: bool) {}
