use gpui::{
    App, Bounds, ElementId, IntoElement, ParentElement, Pixels, Styled as _, Window, canvas,
};

use crate::TextSelectionScopeId;

/// Extends a GPUI parent element with post-layout prepaint observation.
pub trait ElementExt: ParentElement + Sized {
    /// Marks this element subtree as belonging to a text-selection scope.
    fn text_selection_scope(self, scope: TextSelectionScopeId) -> impl IntoElement
    where
        Self: IntoElement,
    {
        crate::text_selection::text_selection_scope(scope, self)
    }

    /// Keeps a text selection that starts inside this element inside it: a
    /// drag pressed anywhere in it, on its text or on blank space, never
    /// reaches text outside it, and one pressed outside never reaches its
    /// text. The text inside still selects together, and a shift-click in
    /// another such element starts a new selection there.
    ///
    /// Text belongs only to the innermost such element around it, so a
    /// selection across an element nested in this one leaves the nested
    /// element's text out.
    ///
    /// `id` must be unique under the nearest ancestor with an id (or the
    /// view): the element is identified by its global element id, which
    /// only includes ancestors that have one, and two elements with the
    /// same id there are treated as one.
    fn contain_text_selection(self, id: impl Into<ElementId>) -> impl IntoElement
    where
        Self: IntoElement,
    {
        crate::text_selection::contain_text_selection(id.into(), self)
    }

    /// Keeps the window's text selection when this element is pressed, for
    /// one that acts on the selection, such as a button beside it: pressing
    /// anywhere on it neither clears the selection nor starts a new one, so
    /// its click still finds the selection. `id` must be unique among this
    /// element's children. Works inside a cached view.
    ///
    /// The window remembers each element marked this way until it closes, so
    /// mark the row of buttons, not each row of a long list.
    fn keep_text_selection(self, id: impl Into<ElementId>) -> Self {
        self.child(crate::text_selection::keep_text_selection(id.into()))
    }

    /// Invokes `callback` during prepaint with this element's resolved bounds.
    ///
    /// `cx.notify()` from this callback is dropped while drawing. To render the
    /// view again after changing its state, notify it from `window.on_next_frame`.
    fn on_prepaint<F>(self, callback: F) -> Self
    where
        F: FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    {
        self.child(
            canvas(
                move |bounds, window, cx| callback(bounds, window, cx),
                |_, _, _, _| {},
            )
            // Without an inset, an absolute child starts after the padding but
            // is still sized to the padding box, overhanging the far edges.
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }
}

impl<T: ParentElement> ElementExt for T {}
