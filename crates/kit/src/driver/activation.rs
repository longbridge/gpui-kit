//! Keeps the application from becoming the active application on macOS.

/// While in the background the application cannot be activated, so
/// `cx.activate(true)` and `window.activate_window()` neither raise it nor
/// take keyboard focus from the application the user is working in.
///
/// Leaving the background restores the policy the application had when it
/// last entered it, so an accessory application does not gain a Dock icon.
#[cfg(target_os = "macos")]
pub(crate) fn set_background(background: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use std::cell::Cell;

    thread_local! {
        static RESTORE: Cell<NSApplicationActivationPolicy> =
            const { Cell::new(NSApplicationActivationPolicy::Regular) };
    }

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    let policy = if background {
        let current = app.activationPolicy();
        if current != NSApplicationActivationPolicy::Prohibited {
            RESTORE.with(|restore| restore.set(current));
        }
        NSApplicationActivationPolicy::Prohibited
    } else {
        RESTORE.with(Cell::get)
    };
    app.setActivationPolicy(policy);
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_background(_: bool) {}
