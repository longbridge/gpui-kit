use gpui::{AnyElement, ElementId, ParentElement, SharedString, StyleRefinement, Styled};

/// One row in a [`Sortable`](super::Sortable) list.
///
/// The `id` is the stable identity of the row. The owner receives it as
/// [`SortableMove::item`](super::SortableMove::item) and
/// [`SortableMove::target`](super::SortableMove::target), so it must stay the
/// same while the row is reordered.
pub struct SortableItem {
    id: ElementId,
    style: StyleRefinement,
    accessibility_label: Option<SharedString>,
    children: Vec<AnyElement>,
    disabled: bool,
}

impl SortableItem {
    /// Creates an item identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            accessibility_label: None,
            children: Vec::new(),
            disabled: false,
        }
    }

    /// Sets the label announced by assistive technology for the row and its
    /// reorder handle.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Disables this row's reorder handle.
    ///
    /// The row itself keeps its normal interaction; only starting a move is
    /// prevented. Default is `false`.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn id(&self) -> &ElementId {
        &self.id
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        ElementId,
        StyleRefinement,
        Option<SharedString>,
        Vec<AnyElement>,
        bool,
    ) {
        (
            self.id,
            self.style,
            self.accessibility_label,
            self.children,
            self.disabled,
        )
    }
}

impl ParentElement for SortableItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for SortableItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
