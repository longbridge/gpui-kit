use std::{cell::RefCell, collections::HashSet, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window, div,
    percentage, prelude::FluentBuilder as _, rems,
};

use crate::{
    ActiveTheme as _, Icon, IconName, Sizable, Size, StyledExt as _, h_flex,
    styled::{focus_ring_inside, is_focus_visible},
};
use gpui_base::LogicalStyledExt as _;
use gpui_base::{
    Accordion as BaseAccordion, AccordionHeader as BaseAccordionHeader,
    AccordionItem as BaseAccordionItem, AccordionPanel as BaseAccordionPanel, AccordionTrigger,
    MotionReveal, spring,
};

/// Accordion element.
#[derive(IntoElement)]
pub struct Accordion {
    id: ElementId,
    style: StyleRefinement,
    multiple: bool,
    size: Size,
    bordered: bool,
    disabled: bool,
    children: Vec<AccordionItem>,
    on_toggle_click: Option<Rc<dyn Fn(&[usize], &mut Window, &mut App)>>,
}

impl Accordion {
    /// Create a new Accordion with the given ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            multiple: false,
            size: Size::default(),
            bordered: true,
            children: Vec::new(),
            disabled: false,
            on_toggle_click: None,
        }
    }

    /// Set whether multiple accordion items can be opened simultaneously, default: false
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    /// Set whether the accordion items have borders, default: true
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    /// Set whether the accordion is disabled, default: false
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Adds an AccordionItem to the Accordion.
    pub fn item<F>(mut self, child: F) -> Self
    where
        F: FnOnce(AccordionItem) -> AccordionItem,
    {
        let item = child(AccordionItem::new());
        self.children.push(item);
        self
    }

    /// Sets the on_toggle_click callback for the AccordionGroup.
    ///
    /// The first argument `Vec<usize>` is the indices of the open accordions.
    pub fn on_toggle_click(
        mut self,
        on_toggle_click: impl Fn(&[usize], &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle_click = Some(Rc::new(on_toggle_click));
        self
    }
}

impl Sizable for Accordion {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for Accordion {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Accordion {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open_indices = Rc::new(RefCell::new(HashSet::new()));
        let multiple = self.multiple;
        let last_ix = self.children.len().saturating_sub(1);
        // The group reports a toggle here, from the item that toggled, rather
        // than from a click handler on the group: a keyboard activation is
        // dispatched straight to the focused trigger and never bubbles to the
        // group, so a group-level handler would miss it.
        let on_toggle_click = self.on_toggle_click.filter(|_| !self.disabled);

        BaseAccordion::new(self.id)
            .v_flex()
            .size_full()
            // The bordered accordion is a single rounded card, the items are
            // joined by their separators.
            .when(self.bordered, |this| {
                this.border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius_lg)
                    .overflow_hidden()
            })
            .refine_style(&self.style)
            .children(
                self.children
                    .into_iter()
                    .enumerate()
                    .map(|(ix, accordion)| {
                        if accordion.open {
                            open_indices.borrow_mut().insert(ix);
                        }
                        let disabled = self.disabled || accordion.disabled;

                        accordion
                            .index(ix)
                            .last(ix == last_ix)
                            .with_size(self.size)
                            .disabled(disabled)
                            .on_toggle_click({
                                let open_indices = open_indices.clone();
                                let on_toggle_click = on_toggle_click.clone();
                                move |open, window, cx| {
                                    let mut open_indices = open_indices.borrow_mut();
                                    if *open {
                                        if !multiple {
                                            open_indices.clear();
                                        }
                                        open_indices.insert(ix);
                                    } else {
                                        open_indices.remove(&ix);
                                    }
                                    let mut indices =
                                        open_indices.iter().copied().collect::<Vec<_>>();
                                    drop(open_indices);
                                    // A set has no order, so sort the indices
                                    // before handing them to the application.
                                    indices.sort_unstable();
                                    if let Some(on_toggle_click) = &on_toggle_click {
                                        on_toggle_click(&indices, window, cx);
                                    }
                                }
                            })
                    }),
            )
    }
}

/// An Accordion is a vertically stacked list of items, each of which can be expanded to reveal the content associated with it.
#[derive(IntoElement)]
pub struct AccordionItem {
    index: usize,
    last: bool,
    style: StyleRefinement,
    hover_style: Option<StyleRefinement>,
    title_style: StyleRefinement,
    content_style: StyleRefinement,
    icon: Option<Icon>,
    title: AnyElement,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    children: Vec<AnyElement>,
    open: bool,
    size: Size,
    disabled: bool,
    on_toggle_click: Option<Arc<dyn Fn(&bool, &mut Window, &mut App)>>,
}

impl AccordionItem {
    /// Create a new AccordionItem.
    pub fn new() -> Self {
        Self {
            index: 0,
            last: false,
            style: StyleRefinement::default(),
            hover_style: None,
            title_style: StyleRefinement::default(),
            content_style: StyleRefinement::default(),
            icon: None,
            title: SharedString::default().into_any_element(),
            accessibility_label: None,
            accessibility_id: None,
            children: Vec::new(),
            open: false,
            disabled: false,
            on_toggle_click: None,
            size: Size::default(),
        }
    }

    /// Set the icon for the accordion item.
    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Set the title for the accordion item.
    pub fn title(mut self, title: impl IntoElement) -> Self {
        self.title = title.into_any_element();
        self
    }

    /// Sets the name accessibility clients announce for the item's header button.
    ///
    /// The title can be any element, so the header takes no name from it; set
    /// this to the title's text, or a fuller name, on every item.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Set extra style for the title row.
    pub fn title_style(mut self, style: StyleRefinement) -> Self {
        self.title_style = style;
        self
    }

    /// Set the style of the title row while the mouse is over it.
    ///
    /// There is no hover style by default. The title row is the part that
    /// toggles the item, so the hover feedback belongs there, not on the
    /// whole item.
    pub fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        self.hover_style = Some(f(StyleRefinement::default()));
        self
    }

    /// Set extra style for the content below the title.
    pub fn content_style(mut self, style: StyleRefinement) -> Self {
        self.content_style = style;
        self
    }

    fn index(mut self, index: usize) -> Self {
        self.index = index;
        self
    }

    fn last(mut self, last: bool) -> Self {
        self.last = last;
        self
    }

    fn on_toggle_click(
        mut self,
        on_toggle_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle_click = Some(Arc::new(on_toggle_click));
        self
    }
}

impl ParentElement for AccordionItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Sizable for AccordionItem {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Styled for AccordionItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for AccordionItem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let text_size = match self.size {
            Size::XSmall => rems(0.75),
            Size::Large => rems(1.0),
            _ => rems(0.875),
        };
        let progress = spring(
            (self.index, "accordion-panel"),
            if self.open { 1. } else { 0. },
            cx.theme().motion_tokens().spring_control,
            window,
            cx,
        );
        // The header trigger is the item's one interactive part, so it is the
        // item's keyboard focus stop. The handle is kept in window state, like
        // `Button`'s, so a redraw keeps the same focus identity.
        let focus_handle = window
            .use_keyed_state(("accordion-trigger-focus", self.index), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let focus_visible = is_focus_visible(&focus_handle, window);
        let trigger = AccordionTrigger::new(("trigger", self.index))
            .open(self.open)
            .disabled(self.disabled)
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            // Keep a focused trigger in the dispatch tree when it becomes
            // disabled, so Tab can still leave it in either direction.
            .when(!self.disabled || focus_handle.is_focused(window), |this| {
                this.track_focus(&focus_handle.clone().tab_index(0).tab_stop(!self.disabled))
            })
            .h_flex()
            .flex_row_dir(cx)
            .justify_between()
            .gap_3()
            .font_medium()
            .map(|this| match self.size {
                Size::XSmall => this.py_1().px_1p5(),
                Size::Small => this.py_1p5().px_2(),
                Size::Large => this.py_3().px_4(),
                _ => this.py_2().px_3(),
            })
            .when(self.open, |this| this.text_color(cx.theme().foreground))
            .refine_style(&self.title_style)
            .child(
                h_flex()
                    .flex_row_dir(cx)
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .map(|this| match self.size {
                        Size::XSmall | Size::Small => this.gap_1(),
                        _ => this.gap_2(),
                    })
                    .when_some(self.icon, |this, icon| {
                        this.child(icon.with_size(self.size))
                    })
                    .child(self.title),
            )
            .when(!self.disabled, |this| {
                this.when_some(self.hover_style, |this, hover_style| {
                    this.hover(move |this| this.refine_style(&hover_style))
                })
                .child(
                    Icon::new(IconName::ChevronDown)
                        .xsmall()
                        .flex_none()
                        .text_color(cx.theme().muted_foreground)
                        .rotate(percentage(if self.open { 0.5 } else { 0. })),
                )
                .when_some(self.on_toggle_click, |this, on_toggle_click| {
                    this.on_change(move |open, _, window, cx| {
                        on_toggle_click(&open, window, cx);
                    })
                })
            })
            // The card clips its items, so the ring is drawn inside the
            // header; the outside band would be cut off on every edge.
            .when(focus_visible, |this| focus_ring_inside(this, window, cx));

        div().flex_1().child(
            BaseAccordionItem::new()
                .open(self.open)
                .disabled(self.disabled)
                .header(
                    BaseAccordionHeader::new(trigger)
                        .id(("header", self.index))
                        .w_full(),
                )
                .panel(
                    BaseAccordionPanel::new()
                        .id(("panel", self.index))
                        .open(self.open)
                        // Mounted while the reveal moves; a settled closed panel
                        // unmounts, so its content costs no layout or paint. A
                        // settled spring returns exactly 0, and `!=` keeps a
                        // bouncy theme spring mounted while it dips below 0.
                        // Reduced motion reopens straight to full progress, which
                        // needs the reveal's height from a mounted frame. The
                        // collapsed reveal only measures its content, so the
                        // closed panel stays out of Tab order (#4847).
                        .keep_mounted(progress != 0. || cx.reduce_motion())
                        .w_full()
                        .child(MotionReveal::new(
                            ("content", self.index),
                            // An opening spring starts at exactly 0, where the
                            // reveal skips painting; keep that frame painted so
                            // content focused on open stays in the frame.
                            if self.open {
                                progress.max(f32::MIN_POSITIVE)
                            } else {
                                progress
                            },
                            div()
                                .map(|this| match self.size {
                                    Size::XSmall => this.pb_1().px_1p5(),
                                    Size::Small => this.pb_1p5().px_2(),
                                    Size::Large => this.pb_3().px_4(),
                                    _ => this.pb_2().px_3(),
                                })
                                .refine_style(&self.content_style)
                                .children(self.children)
                                .into_any_element(),
                        )),
                )
                .v_flex()
                .w_full()
                .bg(cx.theme().tokens.accordion)
                .overflow_hidden()
                .when(!self.last, |this| {
                    this.border_b_1().border_color(cx.theme().border)
                })
                .text_size(text_size)
                .refine_style(&self.style),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use gpui::{Context, Render, TestAppContext, div, px};

    use super::*;

    struct Harness;

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Accordion::new("accordion-layout")
                .w(px(240.))
                .h(px(100.))
                .item(|item| {
                    item.open(true)
                        .title(div().debug_selector(|| "first-title".into()).child("First"))
                        .child(div().debug_selector(|| "first-content".into()).h(px(60.)))
                })
                .item(|item| {
                    item.title(
                        div()
                            .debug_selector(|| "second-title".into())
                            .child("Second"),
                    )
                })
        }
    }

    #[gpui::test]
    fn expanded_panel_keeps_content_between_its_header_and_the_next_item(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(|_, _| Harness);
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let first = cx.debug_bounds("first-title").unwrap();
        let content = cx.debug_bounds("first-content").unwrap();
        let second = cx.debug_bounds("second-title").unwrap();
        assert!(first.origin.y < content.origin.y);
        assert!(content.origin.y + content.size.height <= second.origin.y);
    }

    struct Toggle(bool);

    impl Render for Toggle {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Accordion::new("accordion-toggle")
                .w(px(240.))
                .item(|item| {
                    item.open(self.0)
                        .title("Item")
                        .child(div().debug_selector(|| "toggle-content".into()).h(px(60.)))
                })
                .item(|item| item.title("Next"))
        }
    }

    fn content_height(cx: &mut gpui::VisualTestContext) -> Option<gpui::Pixels> {
        cx.update(|window, cx| crate::test_redraw(window, cx));
        cx.debug_bounds("toggle-content")
            .map(|bounds| bounds.size.height)
    }

    #[gpui::test]
    fn settled_closed_panel_unmounts_its_content(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let (view, cx) = cx.add_window_view(|_, _| Toggle(false));
        assert_eq!(content_height(cx), None);

        view.update(cx, |view, cx| {
            view.0 = true;
            cx.notify();
        });
        assert_eq!(content_height(cx), Some(px(60.)));
        for _ in 0..100 {
            cx.executor().advance_clock(Duration::from_millis(16));
            assert_eq!(content_height(cx), Some(px(60.)));
        }

        // The closing reveal keeps the content until the spring settles.
        view.update(cx, |view, cx| {
            view.0 = false;
            cx.notify();
        });
        let mut closing_frames = 0;
        while content_height(cx).is_some() {
            closing_frames += 1;
            assert!(closing_frames < 100, "closed content stayed mounted");
            cx.executor().advance_clock(Duration::from_millis(16));
        }
        assert!(
            closing_frames > 1,
            "content unmounted before the reveal ran"
        );
    }

    struct Reopen {
        open: bool,
        next_y: Rc<RefCell<Vec<gpui::Pixels>>>,
    }

    impl Render for Reopen {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let next_y = self.next_y.clone();
            // A plain parent and `h_auto` so the items do not stretch to
            // fill the window.
            div().child(
                Accordion::new("accordion-reopen")
                    .w(px(240.))
                    .h_auto()
                    .item(|item| item.open(self.open).title("Item").child(div().h(px(60.))))
                    .item(|item| {
                        // Records where the next header lands on every frame.
                        item.title(
                            gpui::canvas(
                                move |bounds, _, _| next_y.borrow_mut().push(bounds.origin.y),
                                |_, _, _, _| {},
                            )
                            .size(px(10.)),
                        )
                    }),
            )
        }
    }

    /// Reopening a panel that unmounted after a settled close starts the
    /// reveal from 0; no frame lays it out at full height first.
    #[gpui::test]
    fn reopening_an_unmounted_panel_starts_collapsed(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let next_y = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view({
            let next_y = next_y.clone();
            move |_, _| Reopen { open: true, next_y }
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        let open = *next_y.borrow().last().unwrap();

        view.update(cx, |view, cx| {
            view.open = false;
            cx.notify();
        });
        for _ in 0..100 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|window, cx| crate::test_redraw(window, cx));
        }
        let closed = *next_y.borrow().last().unwrap();
        assert!(open - closed >= px(60.));

        next_y.borrow_mut().clear();
        view.update(cx, |view, cx| {
            view.open = true;
            cx.notify();
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        let opening = next_y.borrow().clone();
        assert!(!opening.is_empty());
        for y in opening {
            assert!(
                y - closed < px(1.),
                "an opening frame jumped to full height: {y:?} (closed {closed:?})"
            );
        }
    }

    struct KeyboardHarness {
        disabled: bool,
        toggled: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for KeyboardHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let toggled = self.toggled.clone();
            Accordion::new("accordion-keyboard")
                .w(px(240.))
                .item(|item| {
                    item.title("Section")
                        .disabled(self.disabled)
                        .child(div().debug_selector(|| "section-panel".into()).h(px(40.)))
                })
                .on_toggle_click(move |open_ixs, _, _| {
                    *toggled.borrow_mut() = open_ixs.to_vec();
                })
        }
    }

    fn keyboard_harness(
        cx: &mut TestAppContext,
        disabled: bool,
    ) -> (Rc<RefCell<Vec<usize>>>, &mut gpui::VisualTestContext) {
        cx.update(crate::theme::init);
        let toggled = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let toggled = toggled.clone();
            move |_, _| KeyboardHarness { disabled, toggled }
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        (toggled, cx)
    }

    /// Press and release `key` on the focused element. `dispatch_keystroke`
    /// only sends the key down event, and a button-like element activates on
    /// the release.
    fn press(cx: &mut gpui::VisualTestContext, key: &'static str) {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
    }

    /// The header is the item's interactive part, so Tab has to reach it and
    /// Enter or Space then toggles it exactly like a click.
    #[gpui::test]
    fn a_header_is_a_keyboard_focus_stop_and_toggles(cx: &mut TestAppContext) {
        let (toggled, cx) = keyboard_harness(cx, false);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| {
            assert!(
                window.focused(cx).is_some(),
                "Tab must reach the accordion header"
            );
            crate::test_redraw(window, cx);
        });

        press(cx, "enter");
        assert_eq!(*toggled.borrow(), vec![0]);
    }

    /// A disabled item's header is skipped by Tab and stays inert.
    #[gpui::test]
    fn a_disabled_header_is_not_a_keyboard_focus_stop(cx: &mut TestAppContext) {
        let (toggled, cx) = keyboard_harness(cx, true);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| assert!(window.focused(cx).is_none()));

        press(cx, "enter");
        assert!(toggled.borrow().is_empty());
    }

    /// Keyboard focus is visible, while focus handed over programmatically
    /// draws no ring.
    #[gpui::test]
    fn a_keyboard_focused_header_shows_a_focus_ring(cx: &mut TestAppContext) {
        let (_, cx) = keyboard_harness(cx, false);

        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(
            cx.debug_bounds("focus-ring").is_none(),
            "programmatic focus must not draw a ring"
        );

        cx.simulate_keystrokes("down");
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert!(
            cx.debug_bounds("focus-ring").is_some(),
            "keyboard focus must be visible"
        );
    }

    struct ReducedMotionHarness {
        open: bool,
        inner: gpui::FocusHandle,
    }

    impl Render for ReducedMotionHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Accordion::new("accordion-reduced-motion")
                .w(px(240.))
                .item(|item| {
                    item.open(self.open).title("First").child(
                        div()
                            .id("inner-button")
                            .debug_selector(|| "inner-content".into())
                            .track_focus(&self.inner.clone().tab_stop(true))
                            .h(px(40.)),
                    )
                })
                .item(|item| item.title("Second"))
        }
    }

    /// With reduced motion the closed panel stays mounted to keep its height
    /// for the instant reopen, but its controls must not be Tab stops (#4847).
    #[gpui::test]
    fn a_closed_panel_with_reduced_motion_is_not_in_tab_order(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (view, cx) = cx.add_window_view(|_, cx| ReducedMotionHarness {
            open: false,
            inner: cx.focus_handle(),
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        let inner = view.read_with(cx, |view, _| view.inner.clone());

        cx.update(|window, cx| window.focus_next(cx));
        let first = cx.update(|window, cx| window.focused(cx));
        assert!(first.is_some(), "Tab must reach the first header");
        cx.update(|window, cx| window.focus_next(cx));
        cx.update(|window, cx| {
            let second = window.focused(cx);
            assert!(second.is_some(), "Tab must reach the second header");
            assert_ne!(second, first);
            assert_ne!(
                second.as_ref(),
                Some(&inner),
                "Tab entered the closed panel"
            );
        });
        assert!(cx.debug_bounds("inner-content").is_none());

        // Reopening still shows the full content on the first frame.
        view.update(cx, |view, cx| {
            view.open = true;
            cx.notify();
        });
        cx.update(|window, cx| crate::test_redraw(window, cx));
        assert_eq!(
            cx.debug_bounds("inner-content").map(|b| b.size.height),
            Some(px(40.))
        );
        cx.update(|window, cx| {
            window.focus_prev(cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&inner));
        });
    }

    #[cfg(not(feature = "gpui-fast"))]
    fn same_color(left: gpui::Hsla, right: gpui::Hsla) -> bool {
        (left.h - right.h).abs() < 0.001
            && (left.s - right.s).abs() < 0.001
            && (left.l - right.l).abs() < 0.001
            && (left.a - right.a).abs() < 0.001
    }

    /// The header's ring must survive the clipping of the accordion card and
    /// of the item, so every edge of it is painted.
    ///
    /// GPUI Fast composites the clipped card into a layer of its own, whose
    /// quads `Window::painted_quads` does not list, so this reads the scene
    /// on the default backend only.
    #[cfg(not(feature = "gpui-fast"))]
    #[gpui::test]
    fn a_keyboard_focused_header_paints_its_whole_focus_ring(cx: &mut TestAppContext) {
        let (_, cx) = keyboard_harness(cx, false);

        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("down");
        cx.update(|window, cx| crate::test_redraw(window, cx));

        let ring_color =
            cx.update(|_, cx| cx.theme().ring.alpha(crate::styled::FOCUS_RING_OPACITY));
        let (ring, mask) = cx.update(|window, _| {
            let mut ring: Option<(f32, f32, f32, f32)> = None;
            let mut mask: Option<(f32, f32, f32, f32)> = None;
            for quad in window
                .painted_quads()
                .into_iter()
                .filter(|quad| same_color(quad.border_color, ring_color))
            {
                let bounds = quad.bounds;
                let (left, top) = (bounds.origin.x.0, bounds.origin.y.0);
                let (right, bottom) = (left + bounds.size.width.0, top + bounds.size.height.0);
                ring = Some(match ring {
                    None => (left, top, right, bottom),
                    Some((l, t, r, b)) => (l.min(left), t.min(top), r.max(right), b.max(bottom)),
                });

                let clip = quad.content_mask.bounds;
                let (clip_left, clip_top) = (clip.origin.x.0, clip.origin.y.0);
                let (clip_right, clip_bottom) =
                    (clip_left + clip.size.width.0, clip_top + clip.size.height.0);
                mask = Some(match mask {
                    None => (clip_left, clip_top, clip_right, clip_bottom),
                    Some((l, t, r, b)) => (
                        l.min(clip_left),
                        t.min(clip_top),
                        r.max(clip_right),
                        b.max(clip_bottom),
                    ),
                });
            }
            (
                ring.expect("the focused header paints a focus ring"),
                mask.unwrap(),
            )
        });
        let (left, top, right, bottom) = ring;
        let (clip_left, clip_top, clip_right, clip_bottom) = mask;
        assert!(
            clip_left <= left + 0.5
                && clip_top <= top + 0.5
                && clip_right >= right - 0.5
                && clip_bottom >= bottom - 0.5,
            "the focus ring ({left},{top})-({right},{bottom}) is clipped to \
             ({clip_left},{clip_top})-({clip_right},{clip_bottom})"
        );
    }

    struct NamedHarness;

    impl Render for NamedHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Accordion::new("accordion-named")
                .item(|item| {
                    item.title(div().child("Security"))
                        .accessibility_label("Security")
                        .accessibility_id("settings.security")
                })
                .item(|item| item.title(div().child("SSH tunnel")))
        }
    }

    #[gpui::test]
    fn accessibility_label_names_the_header_button(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| NamedHarness);
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let buttons: Vec<_> = gpui_base::test_support::snapshots(window)
                .into_iter()
                .filter(|node| node.role() == Some(gpui::Role::Button))
                .collect();
            assert_eq!(buttons.len(), 2, "one header button per item");
            // `snapshots` has no defined order, so find the header by its id.
            let named = buttons
                .iter()
                .find(|node| node.author_id() == Some("settings.security"))
                .expect("the first header carries its accessibility id");
            assert_eq!(named.label(), Some("Security"));
            assert!(
                buttons
                    .iter()
                    .any(|node| node.author_id().is_none() && node.label().is_none()),
                "the unnamed header keeps no label or id"
            );
        });
    }
}
