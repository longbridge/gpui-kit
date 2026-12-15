//! Cross-element text selection over a region of a window.

use std::{collections::HashMap, panic::AssertUnwindSafe};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ParentElement, Pixels, RenderOnce, Window, div,
};
use gpui_base::ElementExt as _;

/// How many [`SelectionArea`] elements are being drawn, per window.
#[derive(Default)]
struct SelectionAreaDepths(HashMap<gpui::WindowId, usize>);

impl Global for SelectionAreaDepths {}

fn push_area(window_id: gpui::WindowId, cx: &mut App) {
    if !cx.has_global::<SelectionAreaDepths>() {
        cx.set_global(SelectionAreaDepths::default());
    }
    *cx.global_mut::<SelectionAreaDepths>()
        .0
        .entry(window_id)
        .or_default() += 1;
}

fn pop_area(window_id: gpui::WindowId, cx: &mut App) {
    let depths = &mut cx.global_mut::<SelectionAreaDepths>().0;
    let remove = depths.get_mut(&window_id).is_some_and(|depth| {
        *depth = depth.saturating_sub(1);
        *depth == 0
    });
    if remove {
        depths.remove(&window_id);
    }
}

fn area_depth(window_id: gpui::WindowId, cx: &App) -> usize {
    cx.try_global::<SelectionAreaDepths>()
        .and_then(|depths| depths.0.get(&window_id).copied())
        .unwrap_or(0)
}

/// A region whose text selects together, across the elements inside it.
///
/// A drag that starts inside the area stays inside it, and one that starts
/// outside never reaches its text. A [`Label`](crate::label::Label) inside the
/// area joins window text selection without opting in, `TextView` already
/// participates, and a custom renderer joins through
/// [`gpui_base::TextSelectionHandle`]. Nested areas keep a selection inside the
/// innermost one.
///
/// The window needs a [`gpui_base::TextSelectionLayer`], like any window text
/// selection.
///
/// `id` must be unique under the nearest ancestor with an id (or the view):
/// the area is identified by its global element id.
#[derive(IntoElement)]
pub struct SelectionArea {
    id: ElementId,
    children: Vec<AnyElement>,
}

impl SelectionArea {
    /// Create an area identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            children: Vec::new(),
        }
    }

    pub(crate) fn is_inside(window: &Window, cx: &App) -> bool {
        area_depth(window.window_handle().window_id(), cx) > 0
    }
}

impl ParentElement for SelectionArea {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for SelectionArea {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let content = div().children(self.children);
        SelectionAreaMarker {
            child: content.contain_text_selection(self.id).into_any_element(),
        }
    }
}

/// Keeps the area on the selection stack while its subtree is drawn, so text
/// rendered inside can tell that it belongs to an area.
struct SelectionAreaMarker {
    child: AnyElement,
}

impl SelectionAreaMarker {
    fn with_area<T>(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        callback: impl FnOnce(&mut AnyElement, &mut Window, &mut App) -> T,
    ) -> T {
        let window_id = window.window_handle().window_id();
        let child = &mut self.child;
        push_area(window_id, cx);
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| callback(child, window, cx)));
        pop_area(window_id, cx);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

impl Element for SelectionAreaMarker {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout = self.with_area(window, cx, |child, window, cx| {
            child.request_layout(window, cx)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.with_area(window, cx, |child, window, cx| {
            child.prepaint(window, cx);
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with_area(window, cx, |child, window, cx| {
            child.paint(window, cx);
        });
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use gpui::{
        Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render,
        Styled as _, VisualTestContext, point, px,
    };
    use gpui_base::{SelectableText, TextSelection, TextSelectionLayer};

    use crate::label::Label;

    struct SelectionAreaHarness;

    impl Render for SelectionAreaHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = |ix: usize, text: &'static str, height: f32| {
                div()
                    .w(px(300.))
                    .h(px(height))
                    .child(SelectableText::new(("text", ix), text).document_order(ix as u64))
            };
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .relative()
                    .w(px(400.))
                    .child(text(0, "before", 40.))
                    .child(
                        SelectionArea::new("area")
                            .child(text(1, "inside", 20.))
                            .child(text(2, "more", 20.)),
                    )
                    .child(text(3, "after", 40.)),
            )
        }
    }

    struct LabelAreaHarness;

    impl Render for LabelAreaHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(TextSelectionLayer).child(
                div()
                    .relative()
                    .w(px(400.))
                    .child(
                        SelectionArea::new("label-area").child(
                            div()
                                .w(px(300.))
                                .h(px(40.))
                                .child(Label::new("hello selection")),
                        ),
                    )
                    .child(
                        div()
                            .w(px(300.))
                            .h(px(40.))
                            .child(Label::new("outside label")),
                    ),
            )
        }
    }

    fn press(position: Point<Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        });
    }

    fn drag(position: Point<Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_event(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: gpui::Modifiers::default(),
        });
    }

    fn release(cx: &mut VisualTestContext) {
        let position = cx.update(|window, _| window.mouse_position());
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: gpui::Modifiers::default(),
            button: MouseButton::Left,
            click_count: 1,
        });
    }

    fn selection(cx: &mut VisualTestContext) -> String {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            TextSelection::selected_text(window, cx)
        })
    }

    #[gpui::test]
    fn a_drag_stays_in_its_selection_area(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectionAreaHarness);
        assert_eq!(selection(cx), "");

        // From outside into the area: its text is never reached.
        press(point(px(2.), px(5.)), cx);
        drag(point(px(2.), px(45.)), cx);
        let selected = selection(cx);
        assert!(!selected.contains("inside"), "{selected:?}");
        drag(point(px(2.), px(85.)), cx);
        let selected = selection(cx);
        assert!(!selected.contains("inside"), "{selected:?}");
        assert!(selected.starts_with("before"), "{selected:?}");
        release(cx);

        // From inside out: the area keeps the selection.
        press(point(px(2.), px(45.)), cx);
        drag(point(px(2.), px(85.)), cx);
        let selected = selection(cx);
        assert!(selected.starts_with("inside"), "{selected:?}");
        assert!(!selected.contains("after"), "{selected:?}");
        release(cx);
    }

    #[gpui::test]
    fn a_label_in_a_selection_area_selects_without_opting_in(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|_, _| LabelAreaHarness);
        assert_eq!(selection(cx), "");

        // A label outside every area stays plain text.
        press(point(px(2.), px(45.)), cx);
        drag(point(px(200.), px(45.)), cx);
        assert_eq!(selection(cx), "");
        release(cx);

        press(point(px(2.), px(5.)), cx);
        drag(point(px(200.), px(5.)), cx);
        let selected = selection(cx);
        assert!(selected.contains("hello selection"), "{selected:?}");
        release(cx);
    }
}
