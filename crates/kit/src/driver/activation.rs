//! Keeps the application from becoming the active application on macOS.

/// While in the background the application cannot be activated, so
/// `cx.activate(true)` and `window.activate_window()` neither raise it nor
/// take keyboard focus from the application the user is working in.
///
/// Leaving the background restores the policy the application had before,
/// so an accessory application does not gain a Dock icon.
#[cfg(target_os = "macos")]
pub(crate) fn set_background(background: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use std::cell::Cell;

    thread_local! {
        static ORIGINAL: Cell<Option<NSApplicationActivationPolicy>> = const { Cell::new(None) };
    }

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    let current = app.activationPolicy();
    let original = ORIGINAL.with(|original| {
        if original.get().is_none() && current != NSApplicationActivationPolicy::Prohibited {
            original.set(Some(current));
        }
        original.get()
    });
    let policy = if background {
        NSApplicationActivationPolicy::Prohibited
    } else {
        original.unwrap_or(NSApplicationActivationPolicy::Regular)
    };
    app.setActivationPolicy(policy);
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_background(_: bool) {}
