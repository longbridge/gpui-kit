//! AppKit calls that do not depend on window composition.

use std::{cell::Cell, ptr::NonNull};

use block2::RcBlock;
use gpui::{
    App, FocusHandle, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Window,
    point, px,
};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject, runtime::Sel};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::NSObjectProtocol as _;
use wry::WebViewExtMacOS as _;

/// Watches clicks on the page, which AppKit sends straight to WebKit and never to GPUI.
/// Dropping the value stops watching.
pub(crate) struct PageClicks {
    monitor: Retained<AnyObject>,
}

impl Drop for PageClicks {
    fn drop(&mut self) {
        // SAFETY: `monitor` was returned by `addLocalMonitorForEventsMatchingMask:handler:`.
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}

/// Move GPUI focus to the page when it is clicked, as `linux::forward_mouse_down` does on
/// Linux.
///
/// With `forward_input`, the clicks are also dispatched to GPUI: each press on the page, and
/// its release when it comes, wherever the pointer is then. Leave it off when GPUI Fast's
/// window composition hosts the page, because composition already dispatches the presses and
/// releases over native views to GPUI.
pub(crate) fn forward_mouse_down(
    webview: &wry::WebView,
    focus_handle: FocusHandle,
    forward_input: bool,
    window: &Window,
    cx: &App,
) -> Option<PageClicks> {
    let page = webview.webview();
    let handle = window.window_handle();
    let cx = cx.to_async();
    // The buttons pressed on the page whose release GPUI has not received yet.
    let pressed = Cell::new(0u64);
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event and runs local monitors on the main thread.
        let ns_event = unsafe { event.as_ref() };
        if let Some((input, focus)) = page_input(&page, ns_event, forward_input, &pressed) {
            let focus_handle = focus.then(|| focus_handle.clone());
            // The monitor runs inside AppKit's event dispatch; update GPUI once it is done.
            cx.spawn(async move |cx| {
                handle.update(cx, |_, window, cx| {
                    if let Some(input) = input {
                        window.dispatch_event(input, cx);
                    }
                    // The page has the keyboard now. GPUI focus follows it, so the window's
                    // edit commands reach the page, and moving GPUI focus elsewhere later
                    // gives the keyboard back to the GPUI view.
                    if let Some(focus_handle) = focus_handle {
                        window.focus(&focus_handle, cx);
                    }
                })
            })
            .detach();
        }
        event.as_ptr()
    });
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown
        | NSEventMask::LeftMouseUp
        | NSEventMask::RightMouseUp
        | NSEventMask::OtherMouseUp;
    // SAFETY: the handler returns the event it was given, which AppKit keeps alive.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }?;
    Some(PageClicks { monitor })
}

/// What a mouse event means for GPUI: the input to dispatch, if any, and whether GPUI focus
/// moves to the page. `pressed` holds the buttons pressed on the page and not yet released.
fn page_input(
    page: &NSView,
    event: &NSEvent,
    forward_input: bool,
    pressed: &Cell<u64>,
) -> Option<(Option<PlatformInput>, bool)> {
    let (button, down) = match event.r#type() {
        NSEventType::LeftMouseDown => (MouseButton::Left, true),
        NSEventType::RightMouseDown => (MouseButton::Right, true),
        NSEventType::OtherMouseDown => (MouseButton::Middle, true),
        NSEventType::LeftMouseUp => (MouseButton::Left, false),
        NSEventType::RightMouseUp => (MouseButton::Right, false),
        NSEventType::OtherMouseUp => (MouseButton::Middle, false),
        _ => return None,
    };
    let bit = 1u64.checked_shl(event.buttonNumber() as u32).unwrap_or(0);
    let mtm = MainThreadMarker::new()?;
    let window = event.window(mtm)?;
    if page.window().as_deref().map(|w| w as *const _) != Some(&*window as *const _) {
        return None;
    }
    let content = window.contentView()?;
    let location = event.locationInWindow();
    if down {
        // SAFETY: runs on the main thread; the content view's superview is the window's frame
        // view.
        let frame = unsafe { content.superview() };
        let in_frame = frame.map_or(location, |frame| {
            frame.convertPoint_fromView(location, None)
        });
        if !content.hitTest(in_frame)?.isDescendantOf(page) {
            return None;
        }
        if !forward_input {
            return Some((None, true));
        }
        pressed.set(pressed.get() | bit);
    } else {
        if !forward_input || pressed.get() & bit == 0 {
            return None;
        }
        pressed.set(pressed.get() & !bit);
    }
    let local = content.convertPoint_fromView(location, None);
    let y = if content.isFlipped() {
        local.y
    } else {
        content.frame().size.height - local.y
    };
    let position = point(px(local.x as f32), px(y as f32));
    let modifiers = modifiers(event.modifierFlags());
    let click_count = event.clickCount().max(1) as usize;
    let input = if down {
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        })
    } else {
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
        })
    };
    Some((Some(input), down))
}

fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        control: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        platform: flags.contains(NSEventModifierFlags::Command),
        function: flags.contains(NSEventModifierFlags::Function),
    }
}

/// Give the keyboard back to the GPUI view, if the page has it.
///
/// Wry's `focus_parent` makes the GPUI view the first responder unconditionally, so it would
/// also take the keyboard from another page in the same window.
pub(crate) fn release_keyboard(webview: &wry::WebView) {
    let page = webview.webview();
    let has_keyboard = page
        .window()
        .and_then(|window| window.firstResponder())
        .is_some_and(|responder| {
            responder
                .downcast_ref::<NSView>()
                .is_some_and(|view| view.isDescendantOf(&page))
        });
    if has_keyboard {
        let _ = webview.focus_parent();
    }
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
