use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled,
    Window, div, percentage, prelude::FluentBuilder as _, rems,
};
use gpui_base::{A11yDisabledExt as _, LogicalStyledExt as _};
use rust_i18n::t;

use crate::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    spinner::Spinner,
    styled::{focus_ring_inside, is_focus_visible},
    v_flex,
};

/// The outcome of one [`Trace`] step.
///
/// A status pairs a glyph with a text label, so its meaning never depends on
/// color alone. The enum is non-exhaustive: later states, such as a cancelled
/// step, do not break callers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TraceStatus {
    /// The step is still working.
    #[default]
    Running,
    /// The step finished successfully.
    Done,
    /// The step failed.
    Failed,
}

impl TraceStatus {
    /// The short text shown beside the status glyph.
    pub fn label(self) -> SharedString {
        match self {
            Self::Running => t!("Trace.Running").to_string().into(),
            Self::Done => t!("Trace.Done").to_string().into(),
            Self::Failed => t!("Trace.Failed").to_string().into(),
        }
    }

    /// The glyph that accompanies the label.
    pub fn icon(self) -> IconName {
        match self {
            Self::Running => IconName::Loader,
            Self::Done => IconName::CircleCheck,
            Self::Failed => IconName::CircleX,
        }
    }

    fn color(self, cx: &App) -> gpui::Hsla {
        match self {
            Self::Running => cx.theme().muted_foreground,
            Self::Done => cx.theme().success,
            Self::Failed => cx.theme().danger,
        }
    }
}

/// One controlled step row in an agent or task trace.
///
/// `Trace` is a `RenderOnce` value: the application owns the step data and the
/// open state, and [`Trace::on_open_change`] reports a requested change. The
/// header is the row's one focus stop when the step has detail: Tab reaches
/// it, and Enter or Space toggles it exactly like a click. A status always
/// draws its glyph together with a text label.
#[derive(IntoElement)]
pub struct Trace {
    id: ElementId,
    style: StyleRefinement,
    title: SharedString,
    icon: Option<Icon>,
    description: Option<SharedString>,
    status: Option<TraceStatus>,
    detail: Option<AnyElement>,
    open: bool,
    disabled: bool,
    on_open_change: Option<Rc<dyn Fn(bool, &mut Window, &mut App)>>,
}

impl Trace {
    /// Create a trace step with a stable identity and a title.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            title: title.into(),
            icon: None,
            description: None,
            status: None,
            detail: None,
            open: false,
            disabled: false,
            on_open_change: None,
        }
    }

    /// Replace the title.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    /// Set the leading icon.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Set a second line of supporting text.
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Show the step's status.
    pub fn status(mut self, status: TraceStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Set the detail revealed under the row while [`Self::open`] is true.
    pub fn detail(mut self, detail: impl IntoElement) -> Self {
        self.detail = Some(detail.into_any_element());
        self
    }

    /// Set whether the detail is shown, default: false.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Disable the row, default: false.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Handle a requested change of the controlled open state.
    pub fn on_open_change(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }
}

impl Styled for Trace {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Trace {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            style,
            title,
            icon,
            description,
            status,
            detail,
            open,
            disabled,
            on_open_change,
        } = self;

        // The header is the row's one interactive part, so it is the row's
        // keyboard focus stop. The handle lives in window state, like
        // `Button`'s, so a redraw keeps the same focus identity.
        let focus_handle = window
            .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_visible = is_focus_visible(&focus_handle, window);
        let has_detail = detail.is_some();

        let mut header = h_flex()
            .id(id)
            .w_full()
            .gap_2()
            .items_start()
            .rounded(cx.theme().radius)
            .py_1();

        if has_detail {
            header = header.role(Role::Button).aria_expanded(open);
            // Keep a focused header in the dispatch tree when it becomes
            // disabled, so Tab can still leave it in either direction.
            if !disabled || focus_handle.is_focused(window) {
                header = header.track_focus(&focus_handle.clone().tab_index(0).tab_stop(!disabled));
            }
            if !disabled {
                let hover_background = cx.theme().muted.opacity(0.6);
                header = header.hover(move |this| this.bg(hover_background));
                if let Some(on_open_change) = on_open_change {
                    header = header.on_click(move |_: &ClickEvent, window, cx| {
                        on_open_change(!open, window, cx);
                    });
                }
            }
        }

        let header = header
            .when(focus_visible, |this| focus_ring_inside(this, window, cx))
            .when_some(icon, |this, icon| {
                this.child(
                    icon.xsmall()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(cx.theme().foreground)
                            .child(title),
                    )
                    .when_some(description, |this, description| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(description),
                        )
                    }),
            )
            .when_some(status, |this, status| {
                this.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(status.color(cx))
                        .child(match status {
                            TraceStatus::Running => Spinner::new().xsmall().into_any_element(),
                            _ => Icon::new(status.icon()).xsmall().into_any_element(),
                        })
                        .child(status.label()),
                )
            })
            .when(has_detail, |this| {
                this.child(
                    Icon::new(IconName::ChevronDown)
                        .xsmall()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground)
                        .rotate(percentage(if open { 0.5 } else { 0. })),
                )
            });

        // Call at the end of the chain: the wrapper is the root the
        // accessibility node is written to.
        let header = header.a11y_disabled(disabled);

        v_flex()
            .w_full()
            .refine_style(&style)
            .child(header)
            .when(open, |this| {
                this.when_some(detail, |this, detail| {
                    this.child(
                        div()
                            .ps(rems(1.5), cx)
                            .pt_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(detail),
                    )
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, Render, TestAppContext, VisualTestContext,
        div, px,
    };

    use super::*;

    struct Harness {
        open: bool,
        disabled: bool,
        with_detail: bool,
        toggled: Rc<RefCell<Vec<bool>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let toggled = self.toggled.clone();
            let trace = Trace::new("trace-step", "Search the repository")
                .description("3 matches")
                .status(TraceStatus::Done)
                .open(self.open)
                .disabled(self.disabled)
                .on_open_change(move |open, _, _| toggled.borrow_mut().push(open));
            let trace = if self.with_detail {
                trace.detail(
                    div()
                        .debug_selector(|| "trace-detail".into())
                        .h(px(20.))
                        .child("detail"),
                )
            } else {
                trace
            };
            div().w(px(360.)).child(trace)
        }
    }

    fn harness(
        cx: &mut TestAppContext,
        open: bool,
        disabled: bool,
        with_detail: bool,
    ) -> (Rc<RefCell<Vec<bool>>>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let toggled = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let toggled = toggled.clone();
            move |_, _| Harness {
                open,
                disabled,
                with_detail,
                toggled,
            }
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        (toggled, cx)
    }

    /// Press and release `key` on the focused element. The element activates
    /// on the release, like a button.
    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    #[gpui::test]
    fn detail_is_mounted_only_while_open(cx: &mut TestAppContext) {
        let (_, cx) = harness(cx, false, false, true);
        assert!(
            cx.debug_bounds("trace-detail").is_none(),
            "a closed trace must not lay out its detail"
        );
    }

    #[gpui::test]
    fn detail_is_mounted_when_open(cx: &mut TestAppContext) {
        let (_, cx) = harness(cx, true, false, true);
        assert!(
            cx.debug_bounds("trace-detail").is_some(),
            "an open trace must lay out its detail"
        );
    }

    #[gpui::test]
    fn the_header_is_a_keyboard_focus_stop_that_requests_the_opposite_state(
        cx: &mut TestAppContext,
    ) {
        let (toggled, cx) = harness(cx, false, false, true);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| {
            assert!(
                window.focused(cx).is_some(),
                "Tab must reach the trace header"
            );
            crate::test_redraw(window, cx);
        });

        press(cx, "enter");
        assert_eq!(*toggled.borrow(), vec![true]);
        press(cx, "space");
        assert_eq!(*toggled.borrow(), vec![true, true]);
    }

    #[gpui::test]
    fn a_disabled_trace_is_not_a_focus_stop(cx: &mut TestAppContext) {
        let (toggled, cx) = harness(cx, false, true, true);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| assert!(window.focused(cx).is_none()));

        press(cx, "enter");
        assert!(toggled.borrow().is_empty());
    }

    #[gpui::test]
    fn a_trace_without_detail_is_not_a_focus_stop(cx: &mut TestAppContext) {
        let (toggled, cx) = harness(cx, false, false, false);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| assert!(window.focused(cx).is_none()));

        press(cx, "enter");
        assert!(toggled.borrow().is_empty());
    }
}
