//! Windows has no equivalent of the macOS application activation policy.
//! GPUI's `Window::activate_window` goes straight to `PlatformWindow::activate`.
//! Stop it there, before the backend shows a hidden window or sends input.

use crate::{driver::launch, *};
use futures_channel::oneshot::Receiver;
use raw_window_handle as rwh;
use smallvec::SmallVec;
use std::{
    cell::Cell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
    },
};

thread_local! {
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn set_background(background: bool) {
    BACKGROUND.set(background);
}

/// Opens the Windows application with support for the driver's background mode.
pub fn application() -> Application {
    let platform = platform::current_platform(false);
    if matches!(launch::from_env(), launch::Launch::Start(_)) {
        Application::with_platform(Rc::new(DriverPlatform(platform)))
    } else {
        Application::with_platform(platform)
    }
}

/// Gives the client area `size`, keeping the frame around it.
fn resize_without_activation(hwnd: HWND, size: Size<DevicePixels>) -> windows::core::Result<()> {
    let (mut frame, mut client) = (RECT::default(), RECT::default());
    // SAFETY: Both rectangles outlive the calls, and each call returns an
    // error if the window was closed in the meantime.
    unsafe {
        GetWindowRect(hwnd, &mut frame)?;
        GetClientRect(hwnd, &mut client)?;
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            size.width.0 + (frame.right - frame.left) - client.right,
            size.height.0 + (frame.bottom - frame.top) - client.bottom,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
}

struct DriverPlatform(Rc<dyn Platform>);
struct DriverWindow(Box<dyn PlatformWindow>, ForegroundExecutor);

// Forward the methods implemented by the two Windows backends, including
// optional capabilities whose trait defaults would silently turn them off.
macro_rules! forward {
    ($(fn $method:ident(&$this:ident $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
        $(fn $method(&$this, $($arg: $ty),*) $(-> $ret)? {
            $this.0.$method($($arg),*)
        })*
    };
}

impl Platform for DriverPlatform {
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        mut options: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        if BACKGROUND.get() {
            options.focus = false;
        }
        // Windows created before the driver starts or with `foreground on`
        // must also follow later changes to the policy.
        Ok(Box::new(DriverWindow(
            self.0.open_window(handle, options)?,
            self.0.foreground_executor(),
        )))
    }

    fn activate(&self, ignoring_other_apps: bool) {
        if !BACKGROUND.get() {
            self.0.activate(ignoring_other_apps);
        }
    }

    #[cfg(not(feature = "gpui-fast"))]
    forward! {
        fn background_executor(&self) -> BackgroundExecutor;
        fn is_screen_capture_supported(&self) -> bool;
        fn screen_capture_sources(&self) -> Receiver<Result<Vec<Rc<dyn ScreenCaptureSource>>>>;
    }

    forward! {
        fn platform_info(&self) -> PlatformInfo;
        fn foreground_executor(&self) -> ForegroundExecutor;
        fn text_system(&self) -> Arc<dyn PlatformTextSystem>;
        fn run(&self, on_finish_launching: Box<dyn FnOnce()>);
        fn quit(&self);
        fn set_initial_windowing(&self, request: WindowingRequest);
        fn request_windowing(&self, request: WindowingRequest) -> Task<Result<()>>;
        fn restart(&self, binary_path: Option<PathBuf>, arguments: Vec<OsString>);
        fn hide(&self);
        fn hide_other_apps(&self);
        fn unhide_other_apps(&self);
        fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
        fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>>;
        fn on_displays_changed(&self, callback: Box<dyn FnMut()>);
        fn active_window(&self) -> Option<AnyWindowHandle>;
        fn window_appearance(&self) -> WindowAppearance;
        fn open_url(&self, url: &str);
        fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>);
        fn register_url_scheme(&self, url: &str) -> Task<Result<()>>;
        fn prompt_for_paths(&self, options: PathPromptOptions) -> Receiver<Result<Option<Vec<PathBuf>>>>;
        fn prompt_for_new_path(
            &self, directory: &Path, suggested_name: Option<&str>,
        ) -> Receiver<Result<Option<PathBuf>>>;
        fn can_select_mixed_files_and_dirs(&self) -> bool;
        fn reveal_path(&self, path: &Path);
        fn open_with_system(&self, path: &Path);
        fn on_quit(&self, callback: Box<dyn FnMut() -> bool>);
        fn on_reopen(&self, callback: Box<dyn FnMut()>);
        fn on_system_sleep(&self, callback: Box<dyn FnMut()>);
        fn on_system_wake(&self, callback: Box<dyn FnMut()>);
        fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap);
        fn get_menus(&self) -> Option<Vec<OwnedMenu>>;
        fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap);
        fn perform_dock_menu_action(&self, action: usize);
        fn update_jump_list(
            &self, menus: Vec<MenuItem>, entries: Vec<SmallVec<[PathBuf; 2]>>,
        ) -> Task<Vec<SmallVec<[PathBuf; 2]>>>;
        fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>);
        fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>);
        fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>);
        fn thermal_state(&self) -> ThermalState;
        fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>);
        fn prevent_idle_sleep(&self, reason: &str) -> Task<Result<ActivityGuard>>;
        fn power_mode(&self) -> PowerMode;
        fn on_power_mode_change(&self, callback: Box<dyn FnMut()>);
        fn set_app_identity(&self, identifier: &str, name: &str);
        fn show_system_notification(&self, notification: SystemNotification);
        fn dismiss_system_notification(&self, tag: &str) -> Task<()>;
        fn on_system_notification_response(&self, callback: Box<dyn FnMut(SystemNotificationResponse)>);
        fn graphical_environment(&self) -> Option<GraphicalEnvironment>;
        fn app_path(&self) -> Result<PathBuf>;
        fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf>;
        fn set_cursor_style(&self, style: CursorStyle);
        fn hide_cursor_until_mouse_moves(&self);
        fn is_cursor_visible(&self) -> bool;
        fn should_auto_hide_scrollbars(&self) -> bool;
        fn read_from_clipboard(&self) -> Option<ClipboardItem>;
        fn write_to_clipboard(&self, item: ClipboardItem);
        fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>>;
        fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>>;
        fn delete_credentials(&self, url: &str) -> Task<Result<()>>;
        fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout>;
        fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper>;
        fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>);
    }
}

impl rwh::HasWindowHandle for DriverWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        self.0.window_handle()
    }
}

impl rwh::HasDisplayHandle for DriverWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        self.0.display_handle()
    }
}

impl PlatformWindow for DriverWindow {
    fn activate(&self) {
        if !BACKGROUND.get() {
            self.0.activate();
        }
    }

    fn resize(&mut self, size: Size<Pixels>) {
        if !BACKGROUND.get() {
            self.0.resize(size);
            return;
        }
        // GPUI resizes with `SetWindowPos` without `SWP_NOACTIVATE`, which
        // takes the foreground. Like GPUI, resize outside the current update,
        // because the window procedure calls back into the application.
        let hwnd = self.0.get_raw_handle();
        let size = size.to_device_pixels(self.0.scale_factor());
        self.1
            .spawn(async move {
                if let Err(error) = resize_without_activation(hwnd, size) {
                    eprintln!("gpui-kit driver: cannot resize the window: {error}");
                }
            })
            .detach();
    }

    fn set_input_handler(&mut self, handler: PlatformInputHandler) {
        self.0.set_input_handler(handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.take_input_handler()
    }

    fn set_title(&mut self, title: &str) {
        self.0.set_title(title);
    }

    #[cfg(feature = "gpui-fast")]
    forward! {
        fn draw_composed(&self, scene: ComposedScene<'_>);
        fn enable_window_composition(&self) -> Result<()>;
        fn create_native_surface(&self) -> Result<Rc<dyn PlatformSurfaceAttachment>>;
        fn set_composition_order(&self, surfaces: &[PlatformCompositionSurface]) -> Result<()>;
        fn popup_host(&self) -> Option<&dyn PlatformPopupHost>;
    }

    forward! {
        fn bounds(&self) -> Bounds<Pixels>;
        fn is_maximized(&self) -> bool;
        fn window_bounds(&self) -> WindowBounds;
        fn content_size(&self) -> Size<Pixels>;
        fn scale_factor(&self) -> f32;
        fn appearance(&self) -> WindowAppearance;
        fn display(&self) -> Option<Rc<dyn PlatformDisplay>>;
        fn mouse_position(&self) -> Point<Pixels>;
        fn modifiers(&self) -> Modifiers;
        fn capslock(&self) -> Capslock;
        fn prompt(
            &self, level: PromptLevel, msg: &str, detail: Option<&str>, answers: &[PromptButton],
        ) -> Option<Receiver<usize>>;
        fn request_attention(&self);
        fn is_active(&self) -> bool;
        fn visibility(&self) -> WindowVisibility;
        fn is_hovered(&self) -> bool;
        fn background_appearance(&self) -> WindowBackgroundAppearance;
        fn set_background_appearance(&self, appearance: WindowBackgroundAppearance);
        fn minimize(&self);
        fn zoom(&self);
        fn toggle_fullscreen(&self);
        fn is_fullscreen(&self) -> bool;
        fn frame_waker(&self) -> Option<Rc<dyn Fn()>>;
        fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>);
        fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>);
        fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>);
        fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>);
        fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>);
        fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>);
        fn on_moved(&self, callback: Box<dyn FnMut()>);
        fn on_display_changed(&self, callback: Box<dyn FnMut()>);
        fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>);
        fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>);
        fn on_close(&self, callback: Box<dyn FnOnce()>);
        fn on_appearance_changed(&self, callback: Box<dyn FnMut()>);
        fn draw(&self, scene: &Scene);
        fn schedule_frame(&self);
        fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas>;
        fn is_subpixel_rendering_supported(&self) -> bool;
        fn get_raw_handle(&self) -> HWND;
        fn can_start_external_drag(&self) -> bool;
        fn start_external_drag(&self, payload: &ExternalDragPayload) -> bool;
        fn gpu_specs(&self) -> Option<GpuSpecs>;
        fn update_ime_position(&self, bounds: Bounds<Pixels>);
        fn play_system_bell(&self);
        fn a11y_init(&self, callbacks: A11yCallbacks);
        fn a11y_tree_update(&self, update: accesskit::TreeUpdate);
        fn a11y_update_window_bounds(&self);
        fn render_to_image(&self, scene: &Scene) -> Result<image::RgbaImage>;
    }
}
