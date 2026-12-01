//! AppKit calls that do not depend on window composition.

use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{
    App, FocusHandle, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, Window, point, px,
};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject, runtime::Sel};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSView};
use objc2_foundation::NSObjectProtocol as _;
use wry::WebViewExtMacOS as _;

/// Forwards mouse-downs on the page to GPUI and moves GPUI focus to the page.
///
/// AppKit sends a click on the page straight to WebKit, so without this GPUI never sees it
/// and keeps focus on the view clicked before. Dropping the value stops the forwarding.
pub(crate) struct PageClicks {
    monitor: Retained<AnyObject>,
}

impl Drop for PageClicks {
    fn drop(&mut self) {
        // SAFETY: `monitor` was returned by `addLocalMonitorForEventsMatchingMask:handler:`.
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}

/// Start forwarding clicks on the page, as `linux::forward_mouse_down` does on Linux.
pub(crate) fn forward_mouse_down(
    webview: &wry::WebView,
    focus_handle: FocusHandle,
    window: &Window,
    cx: &App,
) -> Option<PageClicks> {
    let page = webview.webview();
    let handle = window.window_handle();
    let cx = cx.to_async();
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event and runs local monitors on the main thread.
        let ns_event = unsafe { event.as_ref() };
        if let Some((button, position, click_count)) = page_click(&page, ns_event) {
            let focus_handle = focus_handle.clone();
            // The monitor runs inside AppKit's event dispatch; update GPUI once it is done.
            cx.spawn(async move |cx| {
                handle.update(cx, |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position,
                            modifiers: Modifiers::default(),
                            click_count,
                            first_mouse: false,
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button,
                            position,
                            modifiers: Modifiers::default(),
                            click_count,
                        }),
                        cx,
                    );
                    // The page has the keyboard now; GPUI focus follows it so the window's
                    // edit commands reach the page, and moving GPUI focus elsewhere later
                    // gives the keyboard back to the GPUI view.
                    window.focus(&focus_handle, cx);
                })
            })
            .detach();
        }
        event.as_ptr()
    });
    let mask =
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
    // SAFETY: the handler returns the event it was given, which AppKit keeps alive.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }?;
    Some(PageClicks { monitor })
}

/// The button, GPUI window position, and click count of a mouse-down that lands on the page.
/// A click on a view drawn above the page, or in another window, returns `None`.
fn page_click(page: &NSView, event: &NSEvent) -> Option<(MouseButton, Point<Pixels>, usize)> {
    let button = match event.r#type() {
        NSEventType::LeftMouseDown => MouseButton::Left,
        NSEventType::RightMouseDown => MouseButton::Right,
        NSEventType::OtherMouseDown => MouseButton::Middle,
        _ => return None,
    };
    let mtm = MainThreadMarker::new()?;
    let window = event.window(mtm)?;
    if page.window().as_deref().map(|w| w as *const _) != Some(&*window as *const _) {
        return None;
    }
    let content = window.contentView()?;
    let location = event.locationInWindow();
    // SAFETY: runs on the main thread; the content view's superview is the window's frame view.
    let frame = unsafe { content.superview() };
    let in_frame = frame.map_or(location, |frame| {
        frame.convertPoint_fromView(location, None)
    });
    if !content.hitTest(in_frame)?.isDescendantOf(page) {
        return None;
    }
    let local = content.convertPoint_fromView(location, None);
    let y = if content.isFlipped() {
        local.y
    } else {
        content.frame().size.height - local.y
    };
    let position = point(px(local.x as f32), px(y as f32));
    Some((button, position, event.clickCount().max(1) as usize))
}

/// Run a standard AppKit edit command, such as `copy:`, on the page.
pub(crate) fn perform_edit_command(webview: &wry::WebView, command: Sel) {
    let page = webview.webview();
    if page.respondsToSelector(command) {
        // SAFETY: the page responds to `command`, an `NSResponder` edit action taking a sender.
        let _: *mut AnyObject = unsafe {
            objc2::msg_send![&*page, performSelector: command, withObject: None::<&AnyObject>]
        };
    }
}

/// Give the page an appearance of its own; `None` inherits the window's again.
pub(crate) fn set_theme(webview: &wry::WebView, theme: wry::Theme) {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization as _, NSAppearanceNameAqua,
        NSAppearanceNameDarkAqua,
    };
    use wry::WebViewExtMacOS as _;

    let name = match theme {
        wry::Theme::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
        wry::Theme::Light => Some(unsafe { NSAppearanceNameAqua }),
        _ => None,
    };
    let appearance = name.and_then(NSAppearance::appearanceNamed);
    webview.webview().setAppearance(appearance.as_deref());
}
