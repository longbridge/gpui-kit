//! Modifiers for pointer events, also while the window is inactive.
//!
//! A Cmd-click on a link brings the browser to the front. macOS sends no
//! `flagsChanged` to an inactive app, and the mouse moves it still delivers to
//! the window carry modifier flags without the held Cmd key, so the editor
//! treated the pointer as "Cmd not held" until the user released and pressed
//! Cmd again inside the app.

use gpui::{Modifiers, Window};

/// The modifiers to use for a pointer event that arrived with
/// `event_modifiers` in `window`.
///
/// While the window is active, the event is up to date and is used as it is.
/// While it is inactive, the current keyboard state is read from the platform
/// where it can be read (macOS); elsewhere the event's modifiers are kept.
pub(crate) fn pointer_modifiers(event_modifiers: Modifiers, window: &Window) -> Modifiers {
    resolve_pointer_modifiers(
        event_modifiers,
        window.is_window_active(),
        current_modifiers,
    )
}

/// Picks the event's modifiers for an active window and the platform's
/// current modifiers (when known) for an inactive one. `current` is only
/// asked for an inactive window.
fn resolve_pointer_modifiers(
    event_modifiers: Modifiers,
    window_active: bool,
    current: impl FnOnce() -> Option<Modifiers>,
) -> Modifiers {
    if window_active {
        return event_modifiers;
    }
    current().unwrap_or(event_modifiers)
}

#[cfg(test)]
thread_local! {
    static TEST_CURRENT_MODIFIERS: std::cell::Cell<Option<Modifiers>> =
        const { std::cell::Cell::new(None) };
}

/// Makes [`pointer_modifiers`] see `modifiers` as the platform's current
/// keyboard state on this thread (`None`: unknown).
#[cfg(test)]
pub(crate) fn set_test_current_modifiers(modifiers: Option<Modifiers>) {
    TEST_CURRENT_MODIFIERS.with(|cell| cell.set(modifiers));
}

#[cfg(test)]
fn current_modifiers() -> Option<Modifiers> {
    TEST_CURRENT_MODIFIERS.with(std::cell::Cell::get)
}

#[cfg(all(not(test), target_os = "macos"))]
fn current_modifiers() -> Option<Modifiers> {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};

    // The hardware state, also while another app is active.
    let flags = NSEvent::modifierFlags_class();
    Some(Modifiers {
        control: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        platform: flags.contains(NSEventModifierFlags::Command),
        function: flags.contains(NSEventModifierFlags::Function),
    })
}

#[cfg(all(not(test), not(target_os = "macos")))]
fn current_modifiers() -> Option<Modifiers> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command() -> Modifiers {
        Modifiers {
            platform: true,
            ..Default::default()
        }
    }

    #[test]
    fn active_window_uses_the_event_without_asking_the_platform() {
        let resolved = resolve_pointer_modifiers(command(), true, || {
            panic!("the platform must not be asked for an active window")
        });
        assert_eq!(resolved, command());

        let resolved = resolve_pointer_modifiers(Modifiers::default(), true, || Some(command()));
        assert_eq!(resolved, Modifiers::default());
    }

    #[test]
    fn inactive_window_uses_the_platform_state() {
        // Cmd held after the click, the stale event has no modifiers.
        let resolved = resolve_pointer_modifiers(Modifiers::default(), false, || Some(command()));
        assert_eq!(resolved, command());

        // Cmd released while another app is active.
        let resolved = resolve_pointer_modifiers(command(), false, || Some(Modifiers::default()));
        assert_eq!(resolved, Modifiers::default());
    }

    #[test]
    fn inactive_window_keeps_the_event_when_the_platform_state_is_unknown() {
        let resolved = resolve_pointer_modifiers(command(), false, || None);
        assert_eq!(resolved, command());
    }
}
