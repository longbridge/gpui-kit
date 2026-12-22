use gpui::App;

/// Makes the top-level menu named `name` the macOS Window menu, which the
/// system fills with the open windows and its window-arranging commands.
///
/// GPUI only recognizes a top-level menu literally named "Window", so an
/// application that localizes the name calls this after each
/// [`App::set_menus`]; that call replaces the whole menu bar. Other platforms
/// have no such menu and ignore it.
pub fn set_window_menu(name: &str, cx: &mut App) {
    #[cfg(target_os = "macos")]
    macos::set_window_menu(name);
    #[cfg(not(target_os = "macos"))]
    let _ = name;
    let _ = cx;
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    pub(super) fn set_window_menu(name: &str) {
        // `App` lives on the main thread, so this cannot fail from a caller holding one.
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(menu) = app
            .mainMenu()
            .and_then(|bar| bar.itemWithTitle(&NSString::from_str(name)))
            .and_then(|item| item.submenu())
        else {
            return;
        };
        app.setWindowsMenu(Some(&menu));
    }
}
