//! Fallback popup menu for platforms without an OS-native popup (e.g. Linux).
//!
//! It renders gpui-component's drawn [`PopupMenu`] through an overlay held by
//! [`crate::Root`]. Unlike a real native menu it is clipped to the window, but it keeps
//! the [`super::NativeMenu`] API working on every platform.

use crate::{root::WindowState, window_border::popup_must_avoid_shadow};
use gpui::{
    Anchor, App, Context, DismissEvent, Entity, FocusHandle, Focusable, IntoElement, ParentElement,
    Pixels, Point, Render, Subscription, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};

use crate::menu::{PopupMenu, PopupMenuItem};

use super::NativeMenuItem;

/// Overlay held by [`crate::Root`] that renders the active fallback popup menu, if any.
pub(crate) struct FallbackMenuOverlay {
    active: Option<ActiveMenu>,
}

struct ActiveMenu {
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

impl FallbackMenuOverlay {
    pub(crate) fn new() -> Self {
        Self { active: None }
    }

    /// Build a [`PopupMenu`] from `items` and show it anchored at `position`.
    ///
    /// `action_context` is the focus handle the selected action is dispatched
    /// to, matching the native backends (which dispatch to the window's focus).
    #[allow(dead_code)] // Only used where the native menu falls back (e.g. Linux).
    fn show(
        &mut self,
        items: Vec<NativeMenuItem>,
        position: Point<Pixels>,
        action_context: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = build_popup(items, action_context, window, cx);
        menu.update(cx, |menu, _| menu.set_shown_in_popup());

        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.active = None;
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);

        self.active = Some(ActiveMenu {
            menu,
            position,
            _subscription: subscription,
        });
        cx.notify();
    }
}

/// Recursively build a [`PopupMenu`] entity from native menu items.
#[allow(dead_code)] // Only used where the native menu falls back (e.g. Linux).
fn build_popup(
    items: Vec<NativeMenuItem>,
    action_context: Option<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PopupMenu> {
    PopupMenu::build(window, cx, move |mut menu, window, cx| {
        if let Some(handle) = action_context.clone() {
            menu = menu.action_context(handle);
        }
        for item in items {
            menu = match item {
                NativeMenuItem::Separator => menu.separator(),
                NativeMenuItem::Item {
                    label,
                    disabled,
                    checked,
                    icon: Some(icon),
                    action: Some(action),
                } => menu.item(
                    PopupMenuItem::new(label)
                        .icon(*icon)
                        .action(action)
                        .disabled(disabled)
                        .checked(checked),
                ),
                NativeMenuItem::Item {
                    label,
                    disabled,
                    checked,
                    icon: None,
                    action: Some(action),
                } => menu.item(
                    PopupMenuItem::new(label)
                        .action(action)
                        .disabled(disabled)
                        .checked(checked),
                ),
                NativeMenuItem::Item { action: None, .. } => menu,
                NativeMenuItem::Submenu {
                    label,
                    disabled,
                    items,
                } => {
                    let submenu = build_popup(items, action_context.clone(), window, cx);
                    menu.item(PopupMenuItem::submenu(label, submenu).disabled(disabled))
                }
            };
        }
        menu
    })
}

impl Render for FallbackMenuOverlay {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        const EDGE_MARGIN: Pixels = px(8.);

        div().when_some(self.active.as_ref(), |this, active| {
            let menu = if popup_must_avoid_shadow(false, window) {
                gpui_base::Positioner::corner(Anchor::TopLeft, active.position)
                    .in_deferred()
                    .margin(EDGE_MARGIN)
                    .child(active.menu.clone())
                    .into_any_element()
            } else {
                anchored()
                    .position(active.position)
                    .snap_to_window_with_margin(EDGE_MARGIN)
                    .child(active.menu.clone())
                    .into_any_element()
            };
            this.child(
                deferred(menu).with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY)),
            )
        })
    }
}

/// Show the fallback popup menu through [`crate::Root`]'s overlay.
#[allow(dead_code)] // Only called where the native menu falls back (e.g. Linux).
pub(super) fn show(
    items: Vec<NativeMenuItem>,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let action_context = window.focused(cx);
    let Some(overlay) = WindowState::native_menu_overlay(window, cx) else {
        return;
    };
    overlay.update(cx, |overlay, cx| {
        overlay.show(items, position, action_context, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, size};

    gpui::actions!(fallback_menu_test, [Run]);

    /// A menu too tall for the window stays 8px clear of its edges.
    #[gpui::test]
    fn a_menu_taller_than_the_window_stays_inside(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (overlay, cx) = cx.add_window_view(|_, _| FallbackMenuOverlay::new());
        cx.simulate_resize(size(px(400.), px(200.)));
        cx.update(|window, cx| {
            let items = (0..20)
                .map(|ix| NativeMenuItem::Item {
                    label: format!("Item {ix}").into(),
                    icon: None,
                    disabled: false,
                    checked: false,
                    action: Some(Box::new(Run)),
                })
                .collect();
            overlay.update(cx, |overlay, cx| {
                overlay.show(items, Point::new(px(20.), px(20.)), None, window, cx)
            });
            // GPUI Fast knows the menu's room from its first draw.
            for _ in 0..2 {
                window.refresh();
                window.draw(cx).clear(cx);
            }
            let menu = gpui_base::test_support::find(window, &[], &"popup-menu".into())
                .expect("the menu is open")
                .bounds();
            assert_eq!((menu.top(), menu.bottom()), (px(8.), px(192.)));
        });

        // Off the window's shadow, a `Positioner` in the `deferred` places it.
        const SHADOW: Pixels = px(20.);
        let handle = cx.update(|window, _| {
            window.set_client_inset(SHADOW);
            window.window_handle()
        });
        cx.simulate_window_decorations_change(
            handle,
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        cx.update(|window, cx| {
            for _ in 0..2 {
                window.refresh();
                window.draw(cx).clear(cx);
            }
            assert!(popup_must_avoid_shadow(false, window));
            let menu = gpui_base::test_support::find(window, &[], &"popup-menu".into())
                .expect("the menu is open");
            assert!(menu.bounds().top() >= SHADOW, "{:?}", menu.bounds());
            let path = format!("{:?}", menu.path());
            assert!(!path.contains("Positioner"), "{path}");
        });
    }
}
