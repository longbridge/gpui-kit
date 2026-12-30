//! Reveal keyboard focus using the same dispatch path as the key bindings.
//! GPUI exposes a focus handle but not its layout bounds. The innermost
//! control supplies those bounds, then scroll owners adjust them inside out.
//! Keep this separate from prepaint autoscroll requests for selections/carets.
//!
//! The same path tells scroll owners that a key moved the selection or the
//! caret in them, so that their scrollbars show for the scroll it causes.

use std::{any::TypeId, cell::Cell, rc::Rc};

use crate::{
    ScrollbarAxis, ScrollbarHandle, actions, input,
    scroll_bounce::{forget_taken_scrolls, note_taken_scroll, taken_scroll_count},
};
use gpui::{
    Action, App, Bounds, DispatchPhase, InteractiveElement, Pixels, Subscription, Window, px,
};

/// Compare focus across one navigation key dispatch, including bindings,
/// raw key handlers that stop propagation and Root's unfocused Tab fallback.
/// Keyboard modality alone would also catch later programmatic focus changes.
pub(crate) fn observe_navigation(window: &Window, cx: &mut App) -> Subscription {
    let handle = window.window_handle();
    let generation = Rc::new(Cell::new(0_u64));
    cx.intercept_keystrokes(move |event, window, cx| {
        if window.window_handle() != handle {
            return;
        }
        // More than one key can be dispatched before deferred effects run.
        // Only the last dispatch can still own the resulting focus.
        let current = generation.get().wrapping_add(1);
        generation.set(current);
        let key = &event.keystroke;
        let mods = key.modifiers;
        if mods.control
            || mods.alt
            || mods.platform
            || mods.function
            || !matches!(
                key.key.as_str(),
                "tab" | "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
            )
        {
            return;
        }

        let generation = generation.clone();
        let before = window.focused(cx).map(|focus| focus.downgrade());
        window.defer(cx, move |window, cx| {
            if generation.get() == current
                && window.last_input_was_keyboard()
                && let Some(focus) = window.focused(cx)
                && before.as_ref().is_none_or(|previous| previous != &focus)
            {
                focus.dispatch_action(&RevealFocus::default(), window, cx);
            }
        });
    })
}

/// What a key moved, which a scroll area may follow. Keys that edit, such as
/// moving a line, count as typing and are not among them.
#[derive(Clone, Copy, PartialEq)]
enum Moved {
    Selection,
    Caret,
}

impl Moved {
    fn by(action: &dyn Action) -> Option<Self> {
        macro_rules! is_any {
            ($($action:ty),+ $(,)?) => {
                $(action.as_any().is::<$action>())||+
            };
        }
        if is_any!(
            actions::SelectUp,
            actions::SelectDown,
            actions::SelectLeft,
            actions::SelectRight,
            actions::SelectFirst,
            actions::SelectLast,
            actions::SelectPrevColumn,
            actions::SelectNextColumn,
            actions::SelectPageUp,
            actions::SelectPageDown,
            actions::ExtendSelectionUp,
            actions::ExtendSelectionDown,
            actions::ExtendSelectionLeft,
            actions::ExtendSelectionRight,
            actions::ExtendSelectionToFirst,
            actions::ExtendSelectionToLast,
            actions::ExtendSelectionPageUp,
            actions::ExtendSelectionPageDown,
            crate::tree::SelectEdge,
        ) {
            Some(Self::Selection)
        } else if is_any!(
            input::MoveUp,
            input::MoveDown,
            input::MoveLeft,
            input::MoveRight,
            input::MoveHome,
            input::MoveEnd,
            input::MovePageUp,
            input::MovePageDown,
            input::MoveToStart,
            input::MoveToEnd,
            input::MoveToPreviousWord,
            input::MoveToNextWord,
            input::SelectToStartOfLine,
            input::SelectToEndOfLine,
            input::SelectToStart,
            input::SelectToEnd,
            input::SelectToPreviousWordStart,
            input::SelectToNextWordEnd,
            input::AddCursorAbove,
            input::AddCursorBelow,
            input::SelectNextOccurrence,
            input::SelectAllOccurrences,
        ) {
            Some(Self::Caret)
        } else {
            None
        }
    }
}

/// Tell the scroll areas around the focus which key binding just moved the
/// selection or the caret. Observers get the action a key ran, so custom
/// bindings count, and typing and actions of the application do not.
pub(crate) fn observe_key_scrolls(window: &Window, cx: &mut App) -> Subscription {
    let handle = window.window_handle();
    cx.observe_keystrokes(move |event, window, cx| {
        if window.window_handle() != handle {
            return;
        }
        let Some(moved) = event.action.as_deref().and_then(Moved::by) else {
            return;
        };
        // Dispatching here would change whether the key counts as handled.
        window.defer(cx, move |window, cx| {
            let Some(focus) = window.focused(cx) else {
                return;
            };
            let before = taken_scroll_count(cx);
            focus.dispatch_action(&RevealFocus::moved(moved), window, cx);
            let count = taken_scroll_count(cx);
            if count == before {
                return;
            }
            // The scroll is laid out in the next frame. A key that changed
            // nothing draws none, and its note must not outlive that frame
            // and claim a later scroll of the application.
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, cx| forget_taken_scrolls(count, cx));
            });
        });
    })
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
}

// This message lives for one synchronous dispatch. Listeners and their
// geometry live in GPUI's painted tree, including reused cached subtrees.
#[derive(Action, Clone, Default, PartialEq)]
#[action(no_json, no_register)]
struct RevealFocus {
    target: Cell<Option<Target>>,
    /// Set when a key moved the selection or the caret instead of the focus.
    moved: Option<Moved>,
}

impl RevealFocus {
    fn moved(moved: Moved) -> Self {
        Self {
            target: Cell::default(),
            moved: Some(moved),
        }
    }
}

fn on_reveal(window: &mut Window, f: impl Fn(&RevealFocus, &mut Window, &mut App) + 'static) {
    window.on_action(
        TypeId::of::<RevealFocus>(),
        move |action, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                f(action.downcast_ref().unwrap(), window, cx);
                cx.propagate();
            }
        },
    );
}

pub(crate) fn control(bounds: Bounds<Pixels>, window: &mut Window) {
    let clip = window.content_mask().bounds;
    on_reveal(window, move |request, _, _| {
        if request.target.get().is_none() {
            request.target.set(Some(Target { bounds, clip }));
        }
    });
}

/// A native ScrollHandle can report overflow even along a locked axis.
/// Lists scroll vertically. VirtualList owns its own axis and listener.
pub(crate) fn scroll_axes(child: &mut gpui::AnyElement) -> Option<ScrollbarAxis> {
    use gpui::{Div, Overflow, Stateful};
    if let Some(area) = child.downcast_mut::<Stateful<Div>>() {
        let overflow = &area.interactivity().base_style.overflow;
        return match (overflow.x, overflow.y) {
            (Some(Overflow::Scroll), Some(Overflow::Scroll)) => Some(ScrollbarAxis::Both),
            (Some(Overflow::Scroll), _) => Some(ScrollbarAxis::Horizontal),
            (_, Some(Overflow::Scroll)) => Some(ScrollbarAxis::Vertical),
            _ => None,
        };
    }
    if child.downcast_mut::<crate::VirtualList>().is_some() {
        return None;
    }
    Some(ScrollbarAxis::Vertical)
}

pub(crate) fn viewport(window: &mut Window, handle: Rc<dyn ScrollbarHandle>, axis: ScrollbarAxis) {
    on_reveal(window, move |request, window, cx| {
        request.scroll(handle.as_ref(), axis, window, cx);
    });
}

/// Call `f` when a key moved the caret or the selection of a text area, whose
/// scroll areas around it did not scroll for it.
pub(crate) fn on_caret_moved<E: InteractiveElement>(
    element: E,
    f: impl Fn(&mut Window, &mut App) + 'static,
) -> E {
    element.on_action(move |request: &RevealFocus, window, cx| {
        if request.moved.is_some() {
            f(window, cx);
        } else {
            cx.propagate();
        }
    })
}

// A scrollbar decoration is a sibling of the content. Only its parent
// participates in key dispatch, so Component attaches the handler there. So
// do its lists and tables, whose selection a key moves from outside the
// viewport.
impl crate::Scrollbar {
    #[doc(hidden)]
    pub fn bind_scroll_parent<E: InteractiveElement>(
        parent: E,
        handle: Rc<dyn ScrollbarHandle>,
        axis: ScrollbarAxis,
    ) -> E {
        parent.on_action(move |request: &RevealFocus, window, cx| {
            request.scroll(handle.as_ref(), axis, window, cx);
            cx.propagate();
        })
    }
}

impl RevealFocus {
    fn scroll(
        &self,
        handle: &dyn ScrollbarHandle,
        axis: ScrollbarAxis,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(moved) = self.moved {
            if moved == Moved::Selection {
                note_taken_scroll(handle, window, cx);
            }
            return;
        }
        let Some(mut target) = self.target.get() else {
            return;
        };
        let viewport = handle.viewport_bounds();
        // Deferred popups keep the trigger's dispatch ancestors but escape
        // their clipping. Don't move the page underneath such a popup.
        if target.clip.intersect(&viewport) != target.clip {
            return;
        }
        let bounds = target.bounds;
        let offset = handle.offset();
        let mut next = offset;
        let content = handle.content_size();
        if axis.has_horizontal() {
            let dx = reveal_axis_shift(
                bounds.left(),
                bounds.right(),
                viewport.left(),
                viewport.right(),
            );
            next.x =
                (offset.x + dx).clamp((viewport.size.width - content.width).min(px(0.)), px(0.));
        }
        if axis.has_vertical() {
            let dy = reveal_axis_shift(
                bounds.top(),
                bounds.bottom(),
                viewport.top(),
                viewport.bottom(),
            );
            next.y =
                (offset.y + dy).clamp((viewport.size.height - content.height).min(px(0.)), px(0.));
        }
        if next != offset {
            handle.set_offset(next);
            note_taken_scroll(handle, window, cx);
            target.bounds.origin += next - offset;
            window.refresh();
        }
        // An outer viewport only needs to reveal the portion visible inside
        // this one, even when the control is larger than the inner viewport.
        target.bounds = target.bounds.intersect(&viewport);
        self.target.set(Some(target));
    }
}

/// Computes the signed scroll-offset shift on one axis needed to bring
/// `[part_start, part_end]` into `[viewport_start, viewport_end]`.
///
/// Parts already within the viewport return `0`. Parts larger than the
/// viewport align their leading edge to `viewport_start`.
fn reveal_axis_shift(
    part_start: Pixels,
    part_end: Pixels,
    viewport_start: Pixels,
    viewport_end: Pixels,
) -> Pixels {
    let viewport_len = viewport_end - viewport_start;
    if viewport_len <= px(0.) {
        return px(0.);
    }
    let before = viewport_start - part_start;
    let after = part_end - viewport_end;
    let part_len = part_end - part_start;
    if before > px(0.) || part_len > viewport_len {
        before
    } else if after > px(0.) {
        -after
    } else {
        px(0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Button, FocusTrapElement as _, Root, ScrollBounce};
    use gpui::{
        AppContext as _, Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, KeyUpEvent,
        Keystroke, ParentElement as _, Pixels, Render, ScrollHandle,
        StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext, Window,
        canvas, div, point, px,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    const ROW_COUNT: usize = 12;
    const ROW_HEIGHT: f32 = 40.;
    const VIEWPORT_HEIGHT: f32 = 160.;

    #[test]
    fn axis_shift_reveals_only_when_needed() {
        // Already inside [100, 260]: no movement.
        assert_eq!(
            reveal_axis_shift(px(120.), px(160.), px(100.), px(260.)),
            px(0.)
        );
        // Below viewport: negative shift aligns trailing edges.
        assert_eq!(
            reveal_axis_shift(px(300.), px(340.), px(100.), px(260.)),
            px(-80.)
        );
        // Above viewport: positive shift aligns leading edges.
        assert_eq!(
            reveal_axis_shift(px(40.), px(80.), px(100.), px(260.)),
            px(60.)
        );
        // Taller than viewport: aligns leading edge.
        assert_eq!(
            reveal_axis_shift(px(80.), px(320.), px(100.), px(260.)),
            px(20.)
        );
        assert_eq!(
            reveal_axis_shift(px(100.), px(340.), px(100.), px(260.)),
            px(0.)
        );
        // Degenerate viewport: no movement.
        assert_eq!(
            reveal_axis_shift(px(40.), px(80.), px(100.), px(100.)),
            px(0.)
        );
    }

    struct ScrollListView {
        scroll: ScrollHandle,
        handles: Vec<FocusHandle>,
        trap: Option<FocusHandle>,
        row_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    }

    impl Render for ScrollListView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row_bounds = self.row_bounds.clone();
            let list = div()
                .id("scroll-region")
                .w(px(240.))
                .h(px(VIEWPORT_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(self.handles.iter().enumerate().map(|(ix, handle)| {
                    let row_bounds = row_bounds.clone();
                    Button::new(("row", ix))
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .track_focus(handle)
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    row_bounds.borrow_mut()[ix] = Some(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .size_full(),
                        )
                }));

            let list = ScrollBounce::new("bounce", &self.scroll, list);
            let root = div().tab_group().size_full();
            if let Some(trap) = &self.trap {
                // Without the trap, ordinary traversal would visit this outside stop.
                root.child(div().id("trap").child(list).focus_trap("modal", trap))
                    .child(div().id("outside").tab_index(0).size(px(1.)))
            } else {
                root.child(list)
            }
        }
    }

    struct Harness {
        scroll: ScrollHandle,
        handles: Vec<FocusHandle>,
        row_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    }

    fn mount_scroll_list(
        cx: &mut TestAppContext,
        trapped: bool,
    ) -> (&mut VisualTestContext, Harness) {
        cx.update(crate::init);
        let scroll = ScrollHandle::new();
        let (handles, trap) = cx.update(|cx| {
            let handles = (0..ROW_COUNT)
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect::<Vec<_>>();
            let trap = trapped.then(|| cx.focus_handle());
            (handles, trap)
        });
        let row_bounds = Rc::new(RefCell::new(vec![None; ROW_COUNT]));
        let (_, visual_cx) = cx.add_window_view({
            let scroll = scroll.clone();
            let handles = handles.clone();
            let row_bounds = row_bounds.clone();
            move |window, cx| {
                let view = cx.new(|_| ScrollListView {
                    scroll,
                    handles,
                    trap,
                    row_bounds,
                });
                Root::new(view, window, cx)
            }
        });
        visual_cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        visual_cx.run_until_parked();
        (
            visual_cx,
            Harness {
                scroll,
                handles,
                row_bounds,
            },
        )
    }

    fn redraw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn press_key(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
        redraw(cx);
    }

    fn row_bounds(harness: &Harness, ix: usize) -> Bounds<Pixels> {
        harness.row_bounds.borrow()[ix].expect("row painted")
    }

    fn is_vertically_visible(item: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
        item.top() >= viewport.top() && item.bottom() <= viewport.bottom()
    }

    #[gpui::test]
    fn tab_and_shift_tab_reveal_offscreen_targets_across_both_edges(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        cx.update(|window, cx| {
            harness.handles[0].focus(window, cx);
        });
        redraw(cx);

        let viewport = harness.scroll.bounds();
        assert_eq!(harness.scroll.offset().y, px(0.));
        assert!(
            row_bounds(&harness, 8).top() >= viewport.bottom(),
            "target row must start below the viewport"
        );

        for _ in 0..8 {
            press_key(cx, "tab");
        }

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[8]));
        });
        assert!(harness.scroll.offset().y < px(0.));
        let target_down = row_bounds(&harness, 8);
        assert!(
            is_vertically_visible(target_down, viewport),
            "row 8 ({target_down:?}) must be inside viewport ({viewport:?})"
        );

        assert!(
            row_bounds(&harness, 0).bottom() <= viewport.top(),
            "row 0 must now be above the viewport"
        );

        for _ in 0..8 {
            press_key(cx, "shift-tab");
        }

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[0]));
        });
        let target_up = row_bounds(&harness, 0);
        assert!(
            is_vertically_visible(target_up, viewport),
            "row 0 ({target_up:?}) must be inside viewport ({viewport:?})"
        );
    }

    #[gpui::test]
    fn tab_to_already_visible_target_does_not_scroll(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        cx.update(|window, cx| {
            harness.handles[0].focus(window, cx);
        });
        redraw(cx);

        let viewport = harness.scroll.bounds();
        assert!(is_vertically_visible(row_bounds(&harness, 1), viewport));
        let offset_before = harness.scroll.offset();

        press_key(cx, "tab");

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[1]));
        });
        assert_eq!(harness.scroll.offset(), offset_before);
    }

    #[gpui::test]
    fn pointer_focus_does_not_scroll_partially_clipped_target(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        harness.scroll.set_offset(point(px(0.), px(-20.)));
        cx.update(|window, cx| {
            harness.handles[2].focus(window, cx);
        });
        redraw(cx);

        let viewport = harness.scroll.bounds();
        let row0 = row_bounds(&harness, 0);
        assert!(row0.top() < viewport.top());
        assert!(row0.bottom() > viewport.top());
        let offset_before = harness.scroll.offset();

        let click_point = point(
            row0.origin.x + px(10.),
            (viewport.top() + row0.bottom()) / 2.,
        );
        cx.simulate_click(click_point, Default::default());
        cx.run_until_parked();
        redraw(cx);

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[0]));
        });
        assert_eq!(harness.scroll.offset(), offset_before);
    }

    #[gpui::test]
    fn modified_tab_release_does_not_scroll(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        harness.scroll.set_offset(point(px(0.), px(-20.)));
        cx.update(|window, cx| {
            harness.handles[0].focus(window, cx);
        });
        redraw(cx);

        let offset_before = harness.scroll.offset();
        press_key(cx, "ctrl-tab");
        assert_eq!(harness.scroll.offset(), offset_before);
    }

    #[gpui::test]
    fn focus_trap_wrap_reveals_wrapped_target(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, true);
        let max_y = harness.scroll.max_offset().y;
        harness.scroll.set_offset(point(px(0.), -max_y));
        cx.update(|window, cx| {
            harness.handles[ROW_COUNT - 1].focus(window, cx);
        });
        redraw(cx);

        let viewport = harness.scroll.bounds();
        assert!(row_bounds(&harness, 0).bottom() <= viewport.top());

        press_key(cx, "tab");

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[0]));
        });
        let row0 = row_bounds(&harness, 0);
        assert!(
            is_vertically_visible(row0, viewport),
            "wrapped row 0 ({row0:?}) must be inside viewport ({viewport:?})"
        );

        press_key(cx, "shift-tab");
        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), harness.handles.last());
        });
        assert!(is_vertically_visible(
            row_bounds(&harness, ROW_COUNT - 1),
            viewport
        ));
    }

    #[gpui::test]
    fn shift_tab_wraps_inside_a_scrolled_trap(cx: &mut TestAppContext) {
        struct Form(ScrollHandle, FocusHandle, FocusHandle, FocusHandle);
        impl Render for Form {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let trap = div()
                    .child(Button::new("first").size(px(40.)).track_focus(&self.2))
                    .child(div().h(px(200.)))
                    .child(Button::new("last").size(px(40.)).track_focus(&self.3))
                    .focus_trap("trap", &self.1);
                let list = div()
                    .id("list")
                    .size(px(80.))
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .child(trap)
                    .child(Button::new("outside").size(px(40.)));
                ScrollBounce::new("bounce", &self.0, list)
            }
        }
        cx.update(crate::init);
        let scroll = ScrollHandle::new();
        let handle = scroll.clone();
        let (first, last) = cx.update(|cx| {
            (
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            )
        });
        let target = last.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| Form(handle, cx.focus_handle(), first, last));
            Root::new(view, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        press_key(cx, "tab");
        press_key(cx, "shift-tab");
        cx.update(|window, _| assert!(target.is_focused(window)));
        assert_eq!(scroll.offset().y, px(-200.));
    }

    struct NestedScrollView {
        outer_scroll: ScrollHandle,
        inner_scroll: ScrollHandle,
        inner_handles: Vec<FocusHandle>,
        inner_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    }

    impl Render for NestedScrollView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let inner_bounds = self.inner_bounds.clone();
            let inner = div()
                .id("inner-scroll")
                .w(px(200.))
                .h(px(80.))
                .overflow_y_scroll()
                .track_scroll(&self.inner_scroll)
                .children(self.inner_handles.iter().enumerate().map(|(ix, handle)| {
                    let inner_bounds = inner_bounds.clone();
                    Button::new(("inner-row", ix))
                        .w_full()
                        .h(px(40.))
                        .track_focus(handle)
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    inner_bounds.borrow_mut()[ix] = Some(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .size_full(),
                        )
                }));

            div().tab_group().size_full().child(ScrollBounce::new(
                "bounce",
                &self.outer_scroll,
                div()
                    .id("outer-scroll")
                    .w(px(240.))
                    // A leaked reveal would also move this viewport.
                    .h(px(80.))
                    .overflow_y_scroll()
                    .track_scroll(&self.outer_scroll)
                    .child(ScrollBounce::new("inner", &self.inner_scroll, inner))
                    .child(div().h(px(300.)).w_full()),
            ))
        }
    }

    #[gpui::test]
    fn nested_scroll_region_consumes_its_own_reveal(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let outer_scroll = ScrollHandle::new();
        let inner_scroll = ScrollHandle::new();
        let inner_handles = cx.update(|cx| {
            (0..6)
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect::<Vec<_>>()
        });
        let inner_bounds = Rc::new(RefCell::new(vec![None; 6]));
        let (_, cx) = cx.add_window_view({
            let outer_scroll = outer_scroll.clone();
            let inner_scroll = inner_scroll.clone();
            let inner_handles = inner_handles.clone();
            let inner_bounds = inner_bounds.clone();
            move |window, cx| {
                let view = cx.new(|_| NestedScrollView {
                    outer_scroll,
                    inner_scroll,
                    inner_handles,
                    inner_bounds,
                });
                Root::new(view, window, cx)
            }
        });
        cx.update(|window, cx| {
            window.activate_window();
            inner_handles[0].focus(window, cx);
        });
        redraw(cx);

        let inner_viewport = inner_scroll.bounds();
        assert!(
            inner_bounds.borrow()[4].unwrap().top() >= inner_viewport.bottom(),
            "inner target must start below inner viewport"
        );

        for _ in 0..4 {
            press_key(cx, "tab");
        }

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&inner_handles[4]));
        });
        let target = inner_bounds.borrow()[4].unwrap();
        assert!(is_vertically_visible(target, inner_viewport));
        assert!(inner_scroll.offset().y < px(0.));
        assert_eq!(outer_scroll.offset().y, px(0.));
    }

    struct FullHeightChildView {
        measured: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for FullHeightChildView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let measured = self.measured.clone();
            div().w(px(200.)).h(px(160.)).child(
                Button::new("filling-child").size_full().child(
                    canvas(
                        move |bounds, _, _| *measured.borrow_mut() = Some(bounds),
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
        }
    }

    #[gpui::test]
    fn control_preserves_size_full_layout(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let measured = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view({
            let measured = measured.clone();
            move |window, cx| {
                let view = cx.new(|_| FullHeightChildView { measured });
                Root::new(view, window, cx)
            }
        });
        redraw(cx);
        let bounds = measured.borrow().expect("child painted");
        assert_eq!(bounds.size.width, px(200.));
        assert_eq!(bounds.size.height, px(160.));
    }

    #[gpui::test]
    fn ctrl_released_before_tab_does_not_scroll(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        harness.scroll.set_offset(point(px(0.), px(-20.)));
        cx.update(|window, cx| harness.handles[0].focus(window, cx));
        redraw(cx);

        let before = harness.scroll.offset();
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("ctrl-tab").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::ModifiersChangedEvent::default());
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
        });
        cx.run_until_parked();
        redraw(cx);

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[0]));
        });
        assert_eq!(harness.scroll.offset(), before);
    }

    #[gpui::test]
    fn pointer_focus_between_tab_down_and_up_does_not_scroll(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        harness.scroll.set_offset(point(px(0.), px(-20.)));
        cx.update(|window, cx| harness.handles[1].focus(window, cx));
        redraw(cx);

        let before = harness.scroll.offset();
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        redraw(cx);

        let row = row_bounds(&harness, 0);
        cx.simulate_click(
            point(row.left() + px(10.), row.bottom() - px(10.)),
            Default::default(),
        );
        cx.run_until_parked();
        redraw(cx);

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[0]));
        });
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
        });
        cx.run_until_parked();
        redraw(cx);

        assert_eq!(harness.scroll.offset(), before);
    }

    #[gpui::test]
    fn shift_released_before_tab_still_reveals(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        let max_y = harness.scroll.max_offset().y;
        harness.scroll.set_offset(point(px(0.), -max_y));
        cx.update(|window, cx| harness.handles[8].focus(window, cx));
        redraw(cx);

        let viewport = harness.scroll.bounds();
        assert!(row_bounds(&harness, 7).top() < viewport.top());

        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("shift-tab").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::ModifiersChangedEvent::default());
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
        });
        cx.run_until_parked();
        redraw(cx);

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[7]));
        });
        assert!(is_vertically_visible(row_bounds(&harness, 7), viewport));
    }

    struct WideRowVerticalView {
        scroll: ScrollHandle,
        handles: Vec<FocusHandle>,
        row_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    }

    impl Render for WideRowVerticalView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row_bounds = self.row_bounds.clone();
            div().tab_group().size_full().child(ScrollBounce::new(
                "bounce",
                &self.scroll,
                div()
                    .id("vertical-only")
                    .w(px(240.))
                    .h(px(VIEWPORT_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(self.handles.iter().enumerate().map(|(ix, handle)| {
                        let row_bounds = row_bounds.clone();
                        Button::new(("wide-row", ix))
                            .ml(px(if ix == 1 { 200. } else { 0. }))
                            .w(px(120.))
                            .h(px(ROW_HEIGHT))
                            .track_focus(handle)
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        row_bounds.borrow_mut()[ix] = Some(bounds);
                                    },
                                    |_, _, _, _| {},
                                )
                                .size_full(),
                            )
                    })),
            ))
        }
    }

    #[gpui::test]
    fn vertical_only_container_preserves_horizontal_offset(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let scroll = ScrollHandle::new();
        let handles = cx.update(|cx| {
            (0..6)
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect::<Vec<_>>()
        });
        let bounds = Rc::new(RefCell::new(vec![None; 6]));
        let (_, cx) = cx.add_window_view({
            let scroll = scroll.clone();
            let handles = handles.clone();
            let bounds = bounds.clone();
            move |window, cx| {
                let view = cx.new(|_| WideRowVerticalView {
                    scroll,
                    handles,
                    row_bounds: bounds,
                });
                Root::new(view, window, cx)
            }
        });
        cx.update(|window, cx| {
            window.activate_window();
            handles[0].focus(window, cx);
        });
        redraw(cx);

        let before = scroll.offset();
        let target = bounds.borrow()[1].expect("row 1 painted");
        assert!(scroll.max_offset().x > px(0.));
        assert!(target.right() > scroll.bounds().right());

        press_key(cx, "tab");

        cx.update(|window, cx| {
            assert_eq!(window.focused(cx).as_ref(), Some(&handles[1]));
        });
        assert_eq!(
            scroll.offset().x,
            before.x,
            "vertical-only container changed x offset"
        );
    }

    struct HorizontalOnlyView {
        scroll: ScrollHandle,
        handles: Vec<FocusHandle>,
        item_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    }

    impl Render for HorizontalOnlyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let item_bounds = self.item_bounds.clone();
            div().tab_group().size_full().child(ScrollBounce::new(
                "bounce",
                &self.scroll,
                div()
                    .id("horizontal-only")
                    .flex()
                    .flex_row()
                    .w(px(200.))
                    .h(px(60.))
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(self.handles.iter().enumerate().map(|(ix, handle)| {
                        let item_bounds = item_bounds.clone();
                        Button::new(("col", ix))
                            .flex_shrink_0()
                            .mt(px(if ix == 3 { 40. } else { 0. }))
                            .w(px(100.))
                            .h(px(40.))
                            .track_focus(handle)
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        item_bounds.borrow_mut()[ix] = Some(bounds);
                                    },
                                    |_, _, _, _| {},
                                )
                                .size_full(),
                            )
                    })),
            ))
        }
    }

    #[gpui::test]
    fn horizontal_only_container_reveals_x_and_preserves_y(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let scroll = ScrollHandle::new();
        let handles = cx.update(|cx| {
            (0..5)
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect::<Vec<_>>()
        });
        let bounds = Rc::new(RefCell::new(vec![None; 5]));
        let (_, cx) = cx.add_window_view({
            let scroll = scroll.clone();
            let handles = handles.clone();
            let bounds = bounds.clone();
            move |window, cx| {
                let view = cx.new(|_| HorizontalOnlyView {
                    scroll,
                    handles,
                    item_bounds: bounds,
                });
                Root::new(view, window, cx)
            }
        });
        cx.update(|window, cx| {
            window.activate_window();
            handles[0].focus(window, cx);
        });
        redraw(cx);

        let viewport = scroll.bounds();
        let target_before = bounds.borrow()[3].unwrap();
        assert!(scroll.max_offset().y > px(0.));
        assert!(target_before.left() >= viewport.right());
        assert!(target_before.bottom() > viewport.bottom());

        for _ in 0..3 {
            press_key(cx, "tab");
        }

        let target = bounds.borrow()[3].unwrap();
        assert!(target.left() >= viewport.left() && target.right() <= viewport.right());
        assert!(scroll.offset().x < px(0.));
        assert_eq!(
            scroll.offset().y,
            px(0.),
            "horizontal-only container changed y offset"
        );
    }

    #[gpui::test]
    fn previous_release_does_not_cancel_the_next_tab(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        cx.update(|window, cx| harness.handles[2].focus(window, cx));
        redraw(cx);
        let tab = Keystroke::parse("tab").unwrap();
        // Dispatch the next press before effects from the first release flush.
        cx.update(|window, cx| {
            window.dispatch_keystroke(tab.clone(), cx);
            window.dispatch_event(
                gpui::PlatformInput::KeyUp(KeyUpEvent {
                    keystroke: tab.clone(),
                }),
                cx,
            );
            window.dispatch_keystroke(tab.clone(), cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&harness.handles[4]));
        });
        cx.simulate_event(KeyUpEvent { keystroke: tab });
        redraw(cx);
        assert_eq!(harness.scroll.offset().y, px(-ROW_HEIGHT));
        assert!(is_vertically_visible(
            row_bounds(&harness, 4),
            harness.scroll.bounds()
        ));
    }

    #[gpui::test]
    fn held_tab_reveals_each_stop_before_key_up(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        cx.update(|window, cx| harness.handles[3].focus(window, cx));
        redraw(cx);
        for ix in 4..7 {
            cx.simulate_event(KeyDownEvent {
                keystroke: Keystroke::parse("tab").unwrap(),
                is_held: ix > 4,
                prefer_character_input: false,
            });
            redraw(cx);
            cx.update(|window, _| assert!(harness.handles[ix].is_focused(window)));
            assert_eq!(
                row_bounds(&harness, ix).bottom(),
                harness.scroll.bounds().bottom()
            );
        }
    }

    #[gpui::test]
    fn programmatic_focus_after_keyboard_navigation_stays_put(cx: &mut TestAppContext) {
        let (cx, harness) = mount_scroll_list(cx, false);
        press_key(cx, "tab");
        cx.update(|window, cx| {
            assert!(harness.handles[0].is_focused(window));
            harness.handles[10].focus(window, cx);
        });
        redraw(cx);
        assert_eq!(harness.scroll.offset().y, px(0.));
    }

    struct KeyboardList {
        handle: ScrollHandle,
        target: gpui::Entity<CachedTarget>,
        popup: bool,
    }

    struct CachedTarget(FocusHandle);

    impl Render for CachedTarget {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Button::new("cached").size_full().track_focus(&self.0)
        }
    }

    impl Render for KeyboardList {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let next = self.target.read(cx).0.clone();
            let button = gpui::AnyView::from(self.target.clone())
                .cached(gpui::StyleRefinement::default().w(px(80.)).h(px(40.)));
            ScrollBounce::new(
                "bounce",
                &self.handle,
                div()
                    .id("list")
                    .w(px(100.))
                    .h(px(80.))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(Button::new("first").size(px(40.)).on_key_down(
                        move |event, window, cx| {
                            if event.keystroke.key == "down" || event.keystroke.key == "tab" {
                                next.focus(window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(div().h(px(120.)))
                    .child(if self.popup {
                        gpui::deferred(button).into_any_element()
                    } else {
                        button.into_any_element()
                    })
                    .child(div().h(px(60.))),
            )
            .enabled(false)
        }
    }

    fn navigate(cx: &mut TestAppContext, key: &'static str, popup: bool) -> Pixels {
        cx.update(crate::init);
        let handle = ScrollHandle::new();
        let scroll = handle.clone();
        let focus = cx.update(|cx| cx.focus_handle().tab_stop(true));
        let target = focus.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let target = cx.new(|_| CachedTarget(target));
            let view = cx.new(|_| KeyboardList {
                handle,
                target,
                popup,
            });
            Root::new(view, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        press_key(cx, "tab");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        press_key(cx, key);
        cx.update(|window, _| assert!(focus.is_focused(window)));
        scroll.offset().y
    }

    #[gpui::test]
    fn arrow_key_reveals_a_cached_control_even_when_propagation_stops(cx: &mut TestAppContext) {
        assert_eq!(navigate(cx, "down", false), px(-120.));
    }

    #[gpui::test]
    fn deferred_popup_does_not_scroll_its_trigger(cx: &mut TestAppContext) {
        assert_eq!(navigate(cx, "down", true), px(0.));
    }

    #[gpui::test]
    fn modified_tab_that_moves_focus_does_not_reveal(cx: &mut TestAppContext) {
        for key in ["ctrl-tab", "alt-tab", "cmd-tab"] {
            assert_eq!(navigate(cx, key, false), px(0.));
        }
    }

    #[gpui::test]
    fn virtual_list_reveals_a_partially_visible_stop(cx: &mut TestAppContext) {
        struct Rows(crate::VirtualListScrollHandle);
        impl Render for Rows {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                crate::v_virtual_list(
                    cx.entity(),
                    "rows",
                    Rc::new(vec![gpui::size(px(100.), px(40.)); 10]),
                    |_, range, _, _| {
                        range
                            .map(|ix| Button::new(("row", ix)).w_full().h(px(40.)))
                            .collect()
                    },
                )
                .track_scroll(&self.0)
                .w(px(100.))
                .h(px(60.))
            }
        }
        cx.update(crate::init);
        let handle = crate::VirtualListScrollHandle::new();
        let list = handle.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| Rows(list));
            Root::new(view, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        press_key(cx, "tab");
        assert_eq!(handle.offset().y, px(0.));
        press_key(cx, "tab");
        assert_eq!(handle.offset().y, px(-20.));
        press_key(cx, "shift-tab");
        assert_eq!(handle.offset().y, px(0.));
    }

    #[gpui::test]
    fn oversized_control_aligns_its_leading_edges(cx: &mut TestAppContext) {
        struct Big(ScrollHandle);
        impl Render for Big {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                ScrollBounce::new(
                    "bounce",
                    &self.0,
                    div()
                        .id("area")
                        .size(px(100.))
                        .overflow_scroll()
                        .track_scroll(&self.0)
                        .child(
                            div().size(px(500.)).relative().child(
                                Button::new("big")
                                    .absolute()
                                    .left(px(120.))
                                    .top(px(140.))
                                    .size(px(200.)),
                            ),
                        ),
                )
            }
        }
        cx.update(crate::init);
        let handle = ScrollHandle::new();
        let scroll = handle.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| Big(scroll));
            Root::new(view, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        redraw(cx);
        press_key(cx, "tab");
        assert_eq!(handle.offset(), point(px(-120.), px(-140.)));
    }

    struct MixedStops(Vec<FocusHandle>, ScrollHandle);

    impl Render for MixedStops {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .tab_group()
                .size_full()
                .child(ScrollBounce::new(
                    "bounce",
                    &self.1,
                    div()
                        .id("region")
                        .h(px(30.))
                        .w(px(60.))
                        .overflow_y_scroll()
                        .track_scroll(&self.1)
                        .child(div().h(px(90.)))
                        .child(Button::new("inside").size(px(30.)).track_focus(&self.0[0])),
                ))
                .child(
                    div()
                        .id("outside")
                        .size(px(30.))
                        .track_focus(&self.0[1])
                        .on_key_up(|_, _, cx| cx.stop_propagation()),
                )
        }
    }

    #[gpui::test]
    fn closed_window_releases_keyboard_target(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let handles = cx.update(|cx| {
            vec![
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ]
        });
        let weak = handles[1].downgrade();
        let first = handles[0].clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| MixedStops(handles, ScrollHandle::new()));
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            window.activate_window();
            first.focus(window, cx);
        });
        redraw(cx);
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.focused(cx), weak.upgrade());
            window.remove_window();
        });
        cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "closed window retained focus");
    }

    #[gpui::test]
    fn stopped_tab_release_cannot_reveal_a_later_programmatic_target(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let handles = cx.update(|cx| {
            vec![
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ]
        });
        let first = handles[0].clone();
        let second = handles[1].clone();
        let scroll = ScrollHandle::new();
        let handle = scroll.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| MixedStops(handles, handle));
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            window.activate_window();
            first.focus(window, cx);
        });
        redraw(cx);
        press_key(cx, "tab");
        cx.update(|window, cx| {
            assert_eq!(window.focused(cx), Some(second));
            first.focus(window, cx);
        });
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("tab").unwrap(),
        });
        redraw(cx);
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(first)));
        assert_eq!(scroll.offset().y, px(0.));
    }
}
