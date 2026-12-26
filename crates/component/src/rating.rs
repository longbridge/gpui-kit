use crate::theme::ActiveTheme;
use crate::{
    Disableable, Icon, IconName, Sizable, Size, StyledExt, h_flex, styled::DISABLED_OPACITY,
};
use gpui_base::{A11yDisabledExt as _, LayoutDirection, LogicalStyledExt as _};
use rust_i18n::t;
use std::rc::Rc;

use gpui::{
    App, BoxShadow, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    Keystroke, MouseButton, ParentElement, RenderOnce, Role, StyleRefinement, Styled, Window, div,
    point, prelude::FluentBuilder as _, px,
};
use gpui::{ClickEvent, Hsla, StatefulInteractiveElement};

type ClickHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

/// A simple star Rating element.
///
/// The rating is one tab stop, on the star of its value. The arrow keys, Home
/// and End change the value, and focus follows it.
#[derive(IntoElement)]
pub struct Rating {
    id: ElementId,
    style: StyleRefinement,
    size: Size,
    disabled: bool,
    value: usize,
    max: usize,
    color: Option<Hsla>,
    on_click: Option<ClickHandler>,
}

impl Rating {
    /// Create a new Rating with an `ElementId`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            size: Size::Medium,
            disabled: false,
            value: 0,
            max: 5,
            color: None,
            on_click: None,
        }
    }

    /// Set the star size.
    pub fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }

    /// Disable interaction.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Set active color, default will use `yellow` from theme colors.
    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }

    /// Set initial value (0..=max).
    ///
    /// A value above `max` shows as `max`, whichever of the two is set first.
    pub fn value(mut self, value: usize) -> Self {
        self.value = value;
        self
    }

    /// Set maximum number of stars.
    pub fn max(mut self, max: usize) -> Self {
        self.max = max;
        self
    }

    /// Add on_click handler when the rating changes.
    ///
    /// The `&usize` parameter is the new rating value.
    pub fn on_click(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Styled for Rating {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl Sizable for Rating {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Disableable for Rating {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

struct RaitingState {
    /// To save the default value on init state, to detect external value changes.
    default_value: usize,
    /// To store the current selected value.
    value: usize,
    /// To store the currently hovered value.
    hovered_value: usize,
    /// The focus of the rating, which the star that is the tab stop tracks.
    focus_handle: FocusHandle,
    /// The star (1..=max) that has focus, `None` while the rating has none.
    focused_star: Option<usize>,
}

/// The value a key sets, or `None` for a key the rating does not use.
fn value_for_key(keystroke: &Keystroke, value: usize, max: usize, rtl: bool) -> Option<usize> {
    if keystroke.modifiers.modified() {
        return None;
    }
    let raised = (value + 1).min(max);
    let lowered = value.saturating_sub(1);
    match keystroke.key.as_str() {
        "right" if rtl => Some(lowered),
        "left" if rtl => Some(raised),
        "right" | "up" => Some(raised),
        "left" | "down" => Some(lowered),
        "home" => Some(0),
        "end" => Some(max),
        _ => None,
    }
}

fn handle_key_down(
    state: &Entity<RaitingState>,
    max: usize,
    on_click: Option<&ClickHandler>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    // A parent that already handled the key owns it, as in `RadioGroup`.
    if window.default_prevented() {
        return;
    }
    // Read the value here: a second key can arrive before the next render.
    let value = state.read(cx).value.min(max);
    let rtl = LayoutDirection::global(cx).is_rtl();
    let Some(new) = value_for_key(&event.keystroke, value, max, rtl) else {
        return;
    };

    cx.stop_propagation();
    window.prevent_default();
    state.update(cx, |state, cx| {
        // Zero has no star of its own, so its focus is on the first one.
        state.focused_star = Some(new.max(1));
        cx.notify();
    });
    if new != value {
        set_value(state, new, on_click, window, cx);
    }
}

fn set_value(
    state: &Entity<RaitingState>,
    value: usize,
    on_click: Option<&ClickHandler>,
    window: &mut Window,
    cx: &mut App,
) {
    state.update(cx, |state, cx| {
        state.value = value;
        cx.notify();
    });

    if let Some(on_click) = on_click {
        on_click(&value, window, cx);
    }
}

impl RenderOnce for Rating {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let size = self.size;
        let disabled = self.disabled;
        let max = self.max;
        // Clamp here rather than in the builders, so `.value(7).max(10)`
        // keeps 7 instead of clamping to the default `max` of 5 first.
        let default_value = self.value.min(max);
        let active_color = self.color.unwrap_or(cx.theme().yellow);
        let on_click = self.on_click.clone();

        let state = window.use_keyed_state(id.clone(), cx, |_, cx| RaitingState {
            default_value,
            value: default_value,
            hovered_value: 0,
            focus_handle: cx.focus_handle().tab_stop(true),
            focused_star: None,
        });

        // Reset state if outside has changed `value` prop.
        if state.read(cx).default_value != default_value {
            state.update(cx, |state, _| {
                state.default_value = default_value;
                state.value = default_value;
            });
        }
        let value = state.read(cx).value.min(max);
        let focused = !disabled && state.read(cx).focus_handle.is_focused(window);
        // The single tab stop: the focused star, otherwise the star of the
        // value, or the first star when the value is zero.
        let focused_star = if focused {
            state.read(cx).focused_star
        } else {
            None
        };
        let tab_stop = focused_star.unwrap_or(value).min(max).max(1);
        // Remember the star that `Tab` entered on, and forget it with the focus.
        let focused_star = focused.then_some(tab_stop);
        if !disabled && state.read(cx).focused_star != focused_star {
            state.update(cx, |state, _| state.focused_star = focused_star);
        }
        let ring = cx.theme().ring;
        let radius = cx.theme().radius;

        h_flex()
            .flex_row_dir(cx)
            .id(id)
            .flex_nowrap()
            .when(disabled, |this| this.opacity(DISABLED_OPACITY))
            .refine_style(&self.style)
            .on_hover(window.listener_for(&state, move |state, hovered, _, cx| {
                if !hovered && state.hovered_value != 0 {
                    state.hovered_value = 0;
                    cx.notify();
                }
            }))
            .map(|mut this| {
                for ix in 1..=max {
                    let filled = ix <= value;
                    let hovered = state.read(cx).hovered_value >= ix;

                    this = this.child(
                        div()
                            .id(ix)
                            .role(Role::Button)
                            .aria_label(t!("Rating.Star", value = ix, max = max).to_string())
                            // A star is a toggle: it is pressed while it is
                            // part of the current rating, the same state a
                            // click turns on or off.
                            .aria_toggled(if filled {
                                gpui::accesskit::Toggled::True
                            } else {
                                gpui::accesskit::Toggled::False
                            })
                            // A star is both "toggled" and "selected";
                            // different assistive technology reads one or the
                            // other, so state both (as `Radio` does).
                            .aria_selected(filled)
                            .p_0p5()
                            .flex_none()
                            .flex_shrink_0()
                            .when(filled || (hovered && !disabled), |this| {
                                this.text_color(active_color)
                            })
                            .child(
                                Icon::new(if filled {
                                    IconName::StarFill
                                } else {
                                    IconName::Star
                                })
                                .with_size(size),
                            )
                            .when(!disabled && ix == tab_stop, |this| {
                                this.track_focus(&state.read(cx).focus_handle)
                                    .focus_visible(move |style| {
                                        style.rounded(radius).shadow(vec![BoxShadow {
                                            color: ring,
                                            offset: point(px(0.), px(0.)),
                                            blur_radius: px(0.),
                                            spread_radius: px(2.),
                                            inset: false,
                                        }])
                                    })
                            })
                            .when(!disabled, |this| {
                                // A press moves focus to its star, as it does
                                // for an element with a handle of its own.
                                this.on_mouse_down(
                                    MouseButton::Left,
                                    window.listener_for(&state, move |state, _, window, cx| {
                                        if window.default_prevented() {
                                            return;
                                        }
                                        window.prevent_default();
                                        state.focused_star = Some(ix);
                                        window.focus(&state.focus_handle, cx);
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_move(window.listener_for(
                                    &state,
                                    move |state, _, _, cx| {
                                        if state.hovered_value != ix {
                                            state.hovered_value = ix;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_key_down(crate::actions::claim_enter)
                                .on_click({
                                    let state = state.clone();
                                    let on_click = on_click.clone();
                                    move |_: &ClickEvent, window, cx| {
                                        let new = if value >= ix {
                                            ix.saturating_sub(1)
                                        } else {
                                            ix
                                        };

                                        set_value(&state, new, on_click.as_ref(), window, cx);
                                    }
                                })
                            })
                            .a11y_disabled(disabled),
                    );
                }

                this
            })
            // Keys only get here while a star has focus.
            .when(focused, |this| {
                this.on_key_down(move |event, window, cx| {
                    handle_key_down(&state, max, on_click.as_ref(), event, window, cx)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{
        Context, Entity, FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Render,
        TestAppContext, VisualTestContext, div, point, px, size,
    };
    use gpui_base::LayoutDirection;
    use rust_i18n::t;

    use super::*;

    struct Harness {
        picks: Rc<RefCell<Vec<usize>>>,
        disabled: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let picks = self.picks.clone();
            div().tab_group().size_full().child(
                Rating::new("rating")
                    .max(3)
                    .value(0)
                    .disabled(self.disabled)
                    .on_click(move |value, _, _| picks.borrow_mut().push(*value)),
            )
        }
    }

    fn open(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (&mut VisualTestContext, Rc<RefCell<Vec<usize>>>) {
        cx.update(crate::init);
        let picks = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let picks = picks.clone();
            move |_, _| Harness { picks, disabled }
        });
        cx.simulate_resize(size(px(400.), px(200.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, picks)
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    /// A star is an icon-only action: each one must be a named button, not an
    /// anonymous clickable glyph.
    #[gpui::test]
    fn every_star_is_a_named_button(cx: &mut TestAppContext) {
        let (cx, _) = open(cx, false);
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree");
        let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
        let mut buttons = tree["nodes"]
            .as_object()
            .expect("nodes")
            .values()
            .map(|node| &node["aria"])
            .filter(|aria| aria["role"] == "Button")
            .map(|aria| {
                aria["label"]
                    .as_str()
                    .expect("every star button is named")
                    .to_string()
            })
            .collect::<Vec<_>>();
        buttons.sort();
        let mut expected = vec![
            t!("Rating.Star", value = 1, max = 3).to_string(),
            t!("Rating.Star", value = 2, max = 3).to_string(),
            t!("Rating.Star", value = 3, max = 3).to_string(),
        ];
        expected.sort();
        assert_eq!(buttons, expected);
        assert!(
            !buttons.iter().any(|name| name.contains('{')),
            "star names must interpolate their placeholders, got {buttons:?}"
        );
        assert_eq!(
            buttons
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            buttons.len(),
            "every star must have its own name, got {buttons:?}"
        );
    }

    /// Every star reports whether it is part of the current rating as its
    /// toggle state, so a screen reader hears more than the star's name.
    #[gpui::test]
    fn every_star_reports_whether_it_is_part_of_the_rating(cx: &mut TestAppContext) {
        /// Each named star button with its toggle and selected state, in name
        /// order.
        fn star_states(cx: &mut VisualTestContext) -> Vec<(String, String, Option<bool>)> {
            let json = cx
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("accessibility tree");
            let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
            let mut stars = tree["nodes"]
                .as_object()
                .expect("nodes")
                .values()
                .map(|node| &node["aria"])
                .filter(|aria| aria["role"] == "Button")
                .map(|aria| {
                    (
                        aria["label"]
                            .as_str()
                            .expect("every star button is named")
                            .to_string(),
                        aria["toggled"].as_str().unwrap_or("none").to_string(),
                        aria["selected"].as_bool(),
                    )
                })
                .collect::<Vec<_>>();
            stars.sort();
            stars
        }

        fn expected(on: usize) -> Vec<(String, String, Option<bool>)> {
            let mut states = (1..=3)
                .map(|ix| {
                    let on = ix <= on;
                    (
                        t!("Rating.Star", value = ix, max = 3).to_string(),
                        if on { "True" } else { "False" }.to_string(),
                        Some(on),
                    )
                })
                .collect::<Vec<_>>();
            states.sort();
            states
        }

        let (cx, _) = open(cx, false);
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(star_states(cx), expected(0), "no star at value 0");

        cx.update(|window, cx| {
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        press(cx, "enter");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(star_states(cx), expected(1), "one star at value 1");
    }

    /// A star takes focus like a button and the native activation keys reach
    /// its click handler.
    #[gpui::test]
    fn enter_and_space_select_the_focused_star(cx: &mut TestAppContext) {
        let (cx, picks) = open(cx, false);
        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(
                window.focused(cx).is_some(),
                "a star must be a keyboard focus stop"
            );
            window.draw(cx).clear(cx);
        });

        press(cx, "enter");
        assert_eq!(&*picks.borrow(), &[1], "Enter selects the focused star");

        cx.update(|window, cx| window.draw(cx).clear(cx));
        press(cx, "space");
        assert_eq!(
            &*picks.borrow(),
            &[1, 0],
            "Space on a filled star takes it off, as a click does"
        );
    }

    /// A disabled rating is inert: no star is a focus stop or an activation
    /// target.
    #[gpui::test]
    fn a_disabled_rating_is_not_keyboard_reachable(cx: &mut TestAppContext) {
        let (cx, picks) = open(cx, true);
        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(
                window.focused(cx).is_none(),
                "a disabled rating must not take focus"
            );
        });
        press(cx, "enter");
        assert!(picks.borrow().is_empty());
    }

    /// The rating shows the same value whichever of `value` and `max` is set
    /// first, and a value above `max` shows as `max`.
    #[gpui::test]
    fn value_and_max_apply_in_either_order(cx: &mut TestAppContext) {
        struct Ratings;

        impl Render for Ratings {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(Rating::new("value-first").value(7).max(10))
                    .child(Rating::new("max-first").max(10).value(7))
                    .child(Rating::new("above-max").value(7).max(3))
            }
        }

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| Ratings);
        cx.simulate_resize(size(px(800.), px(200.)));
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree");
        let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
        let filled = |max: usize| {
            tree["nodes"]
                .as_object()
                .expect("nodes")
                .values()
                .map(|node| &node["aria"])
                .filter(|aria| aria["role"] == "Button" && aria["toggled"] == "True")
                .filter(|aria| {
                    (1..=max).any(|ix| {
                        aria["label"] == t!("Rating.Star", value = ix, max = max).to_string()
                    })
                })
                .count()
        };

        assert_eq!(filled(10), 14, "7 stars of 10 in each order");
        assert_eq!(filled(3), 3, "a value above max shows as max");
    }

    /// A five-star rating between two plain focus stops, in an application
    /// that stores the value it is given.
    struct Form {
        value: usize,
        disabled: bool,
        /// Whether the parent handles every key before the rating.
        claims_keys: bool,
        picks: Vec<usize>,
        /// Keys the rating left to its parent.
        unhandled: Vec<Keystroke>,
        before: FocusHandle,
        after: FocusHandle,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .capture_key_down(cx.listener(|this, _, window, _| {
                    if this.claims_keys {
                        window.prevent_default();
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                    this.unhandled.push(event.keystroke.clone());
                }))
                .child(
                    Rating::new("rating")
                        .value(self.value)
                        .disabled(self.disabled)
                        .on_click(cx.listener(|this, value: &usize, _, cx| {
                            this.picks.push(*value);
                            this.value = *value;
                            cx.notify();
                        })),
                )
                .child(div().id("before").size(px(10.)).track_focus(&self.before))
                .child(div().id("after").size(px(10.)).track_focus(&self.after))
        }
    }

    struct Fixture<'a> {
        cx: &'a mut VisualTestContext,
        form: Entity<Form>,
    }

    impl Fixture<'_> {
        fn draw(&mut self) {
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn tab(&mut self) {
            self.cx.update(|window, cx| window.focus_next(cx));
            self.draw();
        }

        fn shift_tab(&mut self) {
            self.cx.update(|window, cx| window.focus_prev(cx));
            self.draw();
        }

        fn press(&mut self, key: &'static str) {
            press(self.cx, key);
            self.draw();
        }

        fn click(&mut self, star: usize) {
            // A medium star is a 16px icon in 2px of padding.
            let x = px(20. * star as f32 - 10.);
            self.cx
                .simulate_click(point(x, px(10.)), Modifiers::default());
            self.draw();
        }

        fn set_value(&mut self, value: usize) {
            self.form.update(self.cx, |form, cx| {
                form.value = value;
                cx.notify();
            });
            self.draw();
        }

        fn set_disabled(&mut self, disabled: bool) {
            self.form.update(self.cx, |form, cx| {
                form.disabled = disabled;
                cx.notify();
            });
            self.draw();
        }

        /// The star that has focus, by its accessible name.
        fn focused_star(&mut self) -> Option<usize> {
            let json = self
                .cx
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("accessibility tree");
            let tree: serde_json::Value = serde_json::from_str(&json).expect("valid tree json");
            let label = &tree["nodes"][tree["gpui_focus"].as_str()?]["aria"]["label"];
            (1..=5).find(|ix| label == &t!("Rating.Star", value = ix, max = 5).to_string())
        }

        /// The value the application holds and the star that has focus.
        fn at(&mut self) -> (usize, Option<usize>) {
            let value = self.form.read_with(self.cx, |form, _| form.value);
            (value, self.focused_star())
        }

        fn picks(&mut self) -> Vec<usize> {
            self.form
                .update(self.cx, |form, _| std::mem::take(&mut form.picks))
        }

        fn is_after_focused(&mut self) -> bool {
            let after = self.form.read_with(self.cx, |form, _| form.after.clone());
            self.cx.update(|window, _| after.is_focused(window))
        }

        fn is_before_focused(&mut self) -> bool {
            let before = self.form.read_with(self.cx, |form, _| form.before.clone());
            self.cx.update(|window, _| before.is_focused(window))
        }
    }

    /// A five-star form with focus on the stop before the rating.
    fn form(cx: &mut TestAppContext, value: usize) -> Fixture<'_> {
        cx.update(crate::init);
        let (form, cx) = cx.add_window_view(|window, cx| {
            let before = cx.focus_handle().tab_index(-1).tab_stop(true);
            before.focus(window, cx);
            Form {
                value,
                disabled: false,
                claims_keys: false,
                picks: Vec::new(),
                unhandled: Vec::new(),
                before,
                after: cx.focus_handle().tab_index(1).tab_stop(true),
            }
        });
        cx.simulate_resize(size(px(400.), px(200.)));
        cx.simulate_accessibility_activation();
        let mut form = Fixture { cx, form };
        form.draw();
        form
    }

    #[gpui::test]
    fn the_rating_is_one_tab_stop_on_the_star_of_its_value(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.tab();
        assert_eq!(f.focused_star(), Some(3), "Tab enters on the current value");
        f.tab();
        assert!(f.is_after_focused(), "the next Tab leaves the rating");
        f.shift_tab();
        assert_eq!(f.focused_star(), Some(3), "Shift+Tab enters on it as well");
        f.shift_tab();
        assert!(f.is_before_focused(), "and leaves with one press");

        f.set_value(5);
        f.tab();
        assert_eq!(f.focused_star(), Some(5), "the stop follows the value");
        f.shift_tab();
        f.set_value(0);
        f.tab();
        assert_eq!(f.focused_star(), Some(1), "the first star stands for zero");
        assert!(f.picks().is_empty(), "moving focus with Tab picks nothing");
    }

    #[gpui::test]
    fn arrows_change_the_value_by_one_and_stop_at_both_ends(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.tab();
        for (key, expected) in [
            ("right", (4, Some(4))),
            ("up", (5, Some(5))),
            ("right", (5, Some(5))),
            ("up", (5, Some(5))),
        ] {
            f.press(key);
            assert_eq!(f.at(), expected, "after {key}");
        }
        assert_eq!(f.picks(), vec![4, 5], "no report at the highest value");

        for (key, expected) in [
            ("left", (4, Some(4))),
            ("down", (3, Some(3))),
            ("left", (2, Some(2))),
            ("down", (1, Some(1))),
            // Zero has no star of its own, so focus stays on the first.
            ("left", (0, Some(1))),
            ("left", (0, Some(1))),
            ("down", (0, Some(1))),
        ] {
            f.press(key);
            assert_eq!(f.at(), expected, "after {key}");
        }
        assert_eq!(
            f.picks(),
            vec![4, 3, 2, 1, 0],
            "no report at the lowest value"
        );

        f.press("right");
        assert_eq!(f.at(), (1, Some(1)), "zero rises to the first star");
        f.tab();
        assert!(f.is_after_focused(), "moving keeps a single tab stop");
    }

    #[gpui::test]
    fn home_and_end_go_to_the_lowest_and_highest_value(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.tab();
        f.press("end");
        assert_eq!(f.at(), (5, Some(5)));
        f.press("end");
        f.press("home");
        assert_eq!(f.at(), (0, Some(1)));
        f.press("home");
        assert_eq!(f.picks(), vec![5, 0], "only a new value is reported");
    }

    #[gpui::test]
    fn left_and_right_swap_in_a_right_to_left_layout(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.cx.update(|_, cx| LayoutDirection::Rtl.set_global(cx));
        f.draw();
        f.tab();
        f.press("left");
        assert_eq!(f.at(), (4, Some(4)), "the next star sits to the left");
        f.press("right");
        assert_eq!(f.at(), (3, Some(3)));
        f.press("up");
        assert_eq!(f.at(), (4, Some(4)), "Up and Down do not swap");
        f.press("down");
        assert_eq!(f.at(), (3, Some(3)));
    }

    #[gpui::test]
    fn keys_with_modifiers_are_left_to_the_application(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.tab();
        for key in ["right", "home"] {
            f.press(key);
        }
        assert_eq!(f.picks(), vec![4, 0]);
        assert!(
            f.form.read_with(f.cx, |form, _| form.unhandled.is_empty()),
            "the rating keeps the keys it uses"
        );

        let keys = ["ctrl-right", "alt-up", "shift-end", "cmd-right"];
        for key in keys {
            f.press(key);
        }
        assert_eq!(f.at(), (0, Some(1)));
        assert!(f.picks().is_empty());
        assert_eq!(
            f.form.read_with(f.cx, |form, _| form.unhandled.clone()),
            keys.map(|key| Keystroke::parse(key).unwrap())
        );
    }

    /// A click or Enter leaves focus on the star it was given to, and the keys
    /// go on from the value it set.
    #[gpui::test]
    fn arrows_continue_from_a_click_and_from_enter(cx: &mut TestAppContext) {
        let mut f = form(cx, 1);
        f.click(4);
        assert_eq!(f.at(), (4, Some(4)));
        f.press("right");
        assert_eq!(f.at(), (5, Some(5)));

        f.click(3);
        assert_eq!(
            f.at(),
            (2, Some(3)),
            "a click on a filled star takes it off"
        );
        f.press("right");
        assert_eq!(f.at(), (3, Some(3)));

        f.press("enter");
        assert_eq!(f.at(), (2, Some(3)), "Enter does the same and keeps focus");
        f.press("left");
        assert_eq!(f.at(), (1, Some(1)));
        assert_eq!(f.picks(), vec![4, 5, 2, 3, 2, 1]);

        f.press("space");
        assert_eq!(f.at(), (0, Some(1)));
        f.click(5);
        f.click(5);
        assert_eq!(f.at(), (4, Some(5)), "focus is off the star of the value");
        f.shift_tab();
        assert!(f.is_before_focused(), "the rating is still one tab stop");
    }

    /// `Questionnaire` moves between its questions with Left and Right in the
    /// capture phase and only prevents the default.
    #[gpui::test]
    fn a_key_a_parent_already_handled_does_not_change_the_value(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.tab();
        f.form.update(f.cx, |form, cx| {
            form.claims_keys = true;
            cx.notify();
        });
        f.draw();
        f.press("left");
        assert_eq!(f.at(), (3, Some(3)));
        assert!(f.picks().is_empty());
    }

    #[gpui::test]
    fn a_disabled_rating_is_no_tab_stop_until_it_is_enabled(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.set_disabled(true);
        f.tab();
        assert!(f.is_after_focused(), "Tab passes over the rating");
        f.set_disabled(false);
        f.shift_tab();
        assert_eq!(f.focused_star(), Some(3));
    }

    /// An application can disable the rating while it saves the new value.
    #[gpui::test]
    fn focus_returns_to_its_star_when_the_rating_is_enabled_again(cx: &mut TestAppContext) {
        let mut f = form(cx, 3);
        f.click(3);
        assert_eq!(f.at(), (2, Some(3)));
        f.set_disabled(true);
        f.set_disabled(false);
        assert_eq!(f.at(), (2, Some(3)));
        f.press("enter");
        assert_eq!(f.at(), (3, Some(3)));
    }

    /// The value a user picked can end up above a `max` that shrinks later.
    #[gpui::test]
    fn a_rating_stays_reachable_when_max_drops_below_its_value(cx: &mut TestAppContext) {
        struct Shrinking {
            max: usize,
        }

        impl Render for Shrinking {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                // Nothing stores the value, so the rating keeps its own.
                Rating::new("rating").max(self.max)
            }
        }

        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|_, _| Shrinking { max: 5 });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        press(cx, "end");
        view.update(cx, |this, cx| {
            this.max = 3;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.blur(cx);
            window.draw(cx).clear(cx);
            window.focus_next(cx);
            assert!(window.focused(cx).is_some());
        });
    }
}
