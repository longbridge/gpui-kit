//! Accessibility-safe caching for retained views.
//!
//! [`AnyView::cached`] replays a view's recorded prepaint and paint ranges on a
//! cache hit. The default GPUI engine does not replay the accessibility nodes
//! recorded with those ranges, so a cached subtree drops out of the
//! accessibility tree on the frame after a hit (#4335). While a screen reader
//! is connected, render the view uncached: the extra work only applies to
//! users running assistive technology.

use gpui::{
    AnyElement, AnyView, IntoElement, ParentElement as _, StyleRefinement, Styled as _, Window, div,
};

/// Embed `view` as a cached element unless accessibility is active.
///
/// The uncached branch keeps the layout `style` asks for, so connecting a
/// screen reader does not move the content.
pub fn cached_unless_a11y(view: AnyView, style: StyleRefinement, window: &Window) -> AnyElement {
    if window.is_a11y_active() {
        let mut container = div();
        *container.style() = style;
        container.child(view).into_any_element()
    } else {
        view.cached(style).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Context, InteractiveElement as _, Render, StatefulInteractiveElement as _,
        TestAppContext,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    struct Action {
        label: &'static str,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Action {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .id(self.label)
                .role(gpui::Role::Button)
                .aria_label(self.label)
                .child(self.label)
        }
    }

    struct Panel {
        cached: AnyView,
        plain: AnyView,
    }

    impl Render for Panel {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(cached_unless_a11y(
                    self.cached.clone(),
                    StyleRefinement::default().size_full(),
                    window,
                ))
                .child(self.plain.clone())
        }
    }

    /// A view reused from a cached frame keeps its accessibility nodes while a
    /// screen reader is connected.
    #[gpui::test]
    fn a_cached_view_keeps_its_accessibility_nodes(cx: &mut TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view(|_, cx| Panel {
            cached: AnyView::from(cx.new(|_| Action {
                label: "Cached action",
                renders: renders.clone(),
            })),
            plain: AnyView::from(cx.new(|_| Action {
                label: "Plain action",
                renders: Rc::new(Cell::new(0)),
            })),
        });
        // Record the cached view's ranges in a frame without accessibility.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility tree");
        assert!(
            json.contains("Plain action"),
            "the uncached control is in the tree: {json}"
        );
        assert!(
            json.contains("Cached action"),
            "a cached control stays in the tree while accessibility is active: {json}"
        );
    }
}
