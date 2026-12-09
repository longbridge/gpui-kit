//! Keeps the application from becoming the active application on macOS.

/// While in the background the application cannot be activated, so
/// `cx.activate(true)` and `window.activate_window()` neither raise it nor
/// take keyboard focus from the application the user is working in.
#[cfg(target_os = "macos")]
pub(crate) fn set_background(background: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let policy = if background {
        NSApplicationActivationPolicy::Prohibited
    } else {
        NSApplicationActivationPolicy::Regular
    };
    NSApplication::sharedApplication(main_thread).setActivationPolicy(policy);
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_background(_: bool) {}
