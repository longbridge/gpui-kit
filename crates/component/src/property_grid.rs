use gpui::{
    AnyElement, App, DefiniteLength, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, RenderOnce, SharedString, StyleRefinement, Styled, Window, div, relative, rems,
};

use crate::{ActiveTheme as _, StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex};

enum Entry {
    Section(SharedString),
    Property {
        label: SharedString,
        value: AnyElement,
    },
}

/// A scrollable, two-column inspector for the properties of a selected object.
///
/// The caller owns the value elements and their state. A row can contain
/// an editor such as an input or switch, or a read-only value.
#[derive(IntoElement)]
pub struct PropertyGrid {
    id: ElementId,
    style: StyleRefinement,
    label_width: DefiniteLength,
    entries: Vec<Entry>,
}

impl PropertyGrid {
    /// Create an empty property grid with a stable identity for scrolling.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            label_width: rems(7.).into(),
            entries: Vec::new(),
        }
    }

    /// Set the preferred label width for all rows. Labels use at most half of the grid.
    pub fn label_width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.label_width = width.into();
        self
    }

    /// Add a full-width heading above the following properties.
    pub fn section(mut self, title: impl Into<SharedString>) -> Self {
        self.entries.push(Entry::Section(title.into()));
        self
    }

    /// Add a labeled value or editor in the shared two-column layout.
    ///
    /// Supply an accessible name on an interactive value when its own visible
    /// label is omitted.
    pub fn property(mut self, label: impl Into<SharedString>, value: impl IntoElement) -> Self {
        self.entries.push(Entry::Property {
            label: label.into(),
            value: value.into_any_element(),
        });
        self
    }
}

impl Styled for PropertyGrid {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for PropertyGrid {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id(self.id)
            .w_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .refine_style(&self.style)
            .child(
                v_flex()
                    .flex_shrink_0()
                    .children(self.entries.into_iter().map(|entry| {
                        match entry {
                            Entry::Section(title) => div()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(theme.border)
                                .bg(theme.muted)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                            Entry::Property { label, value } => h_flex()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .w(self.label_width)
                                        .max_w(relative(0.5))
                                        .flex_shrink_0()
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .child(label),
                                )
                                .child(div().min_w_0().flex_1().child(value)),
                        }
                    })),
            )
            .overflow_y_scrollbar()
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, PropertyGrid};
    use gpui::{DefiniteLength, div, rems};

    #[test]
    fn test_property_grid_builder() {
        let width: DefiniteLength = rems(6.).into();
        let grid = PropertyGrid::new("inspector")
            .label_width(width)
            .section("Layer")
            .property("Name", div())
            .section("Geometry")
            .property("Dimensions", div());

        assert_eq!(grid.label_width, width);
        assert!(matches!(
            grid.entries.as_slice(),
            [
                Entry::Section(layer),
                Entry::Property { label: name, .. },
                Entry::Section(geometry),
                Entry::Property { label: dimensions, .. },
            ] if layer.as_ref() == "Layer"
                && name.as_ref() == "Name"
                && geometry.as_ref() == "Geometry"
                && dimensions.as_ref() == "Dimensions"
        ));
    }
}
