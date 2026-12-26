use crate::theme::ActiveTheme;
use crate::{
    Disableable, Icon, IconName, Sizable, Size, StyledExt, h_flex, styled::DISABLED_OPACITY,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _};
use rust_i18n::t;
use std::rc::Rc;

use gpui::{
    App, BoxShadow, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    StyleRefinement, Styled, Window, div, point, prelude::FluentBuilder as _, px,
};
use gpui::{ClickEvent, Hsla, StatefulInteractiveElement};

/// A simple star Rating element.
#[derive(IntoElement)]
pub struct Rating {
    id: ElementId,
    style: StyleRefinement,
    size: Size,
    disabled: bool,
    value: usize,
    max: usize,
    color: Option<Hsla>,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>>,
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

        let state = window.use_keyed_state(id.clone(), cx, |_, _| RaitingState {
            default_value,
            value: default_value,
            hovered_value: 0,
        });

        // Reset state if outside has changed `value` prop.
        if state.read(cx).default_value != default_value {
            state.update(cx, |state, _| {
                state.default_value = default_value;
                state.value = default_value;
            });
        }
        let value = state.read(cx).value;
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
                            .when(!disabled, |this| {
                                this.focusable()
                                    .tab_stop(true)
                                    .focus_visible(move |style| {
                                        style.rounded(radius).shadow(vec![BoxShadow {
                                            color: ring,
                                            offset: point(px(0.), px(0.)),
                                            blur_radius: px(0.),
                                            spread_radius: px(2.),
                                            inset: false,
                                        }])
                                    })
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

                                            state.update(cx, |state, cx| {
                                                state.value = new;
                                                cx.notify();
                                            });

                                            if let Some(on_click) = &on_click {
                                                on_click(&new, window, cx);
                                            }
                                        }
                                    })
                            })
                            .a11y_disabled(disabled),
                    );
                }

                this
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, Render, TestAppContext, VisualTestContext,
        div, px, size,
    };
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

        cx.update(|window, cx| {
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        press(cx, "space");
        assert_eq!(&*picks.borrow(), &[1, 2], "Space selects the focused star");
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
}
