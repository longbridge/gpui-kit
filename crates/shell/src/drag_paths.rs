//! File paths a script drags inside the window.
//!
//! The in-app counterpart of the platform's [`gpui::ExternalPaths`]: a file
//! row built by a script carries its paths as the drag value, and anything
//! that accepts a drop of paths — a script's `on_drop`, or a host element that
//! listens for [`DraggedPaths`] — receives them the same way it receives files
//! dragged in from the desktop.

use std::path::PathBuf;

use gpui::{Context, IntoElement, ParentElement, Pixels, Point, Render, Styled, Window, div, px};

/// The paths a script element offers with `drag_paths(paths)`.
///
/// They are whatever the script named: nothing here checks that they exist or
/// that the script may read them, so a host that acts on a drop should treat
/// them the way it treats any other script-provided path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraggedPaths {
    paths: Vec<PathBuf>,
}

impl DraggedPaths {
    pub(crate) fn new(paths: Vec<PathBuf>) -> Self {
        Self { paths }
    }

    /// The dragged paths, in the order the script gave them.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

/// The badge that follows the pointer during a drag: the first name, and how
/// many more there are.
pub(crate) struct DraggedPathsPreview {
    pub(crate) label: String,
    pub(crate) cursor_offset: Point<Pixels>,
}

impl DraggedPathsPreview {
    pub(crate) fn new(paths: &DraggedPaths, cursor_offset: Point<Pixels>) -> Self {
        let first = paths
            .paths
            .first()
            .and_then(|path| path.file_name().or(Some(path.as_os_str())))
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let label = match paths.paths.len() {
            0 | 1 => first,
            count => format!("{first} (+{})", count - 1),
        };
        Self {
            label,
            cursor_offset,
        }
    }
}

impl Render for DraggedPathsPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = gpui_base::Theme::global(cx).tokens.colors;
        // GPUI places the preview at the grab offset inside the source. The
        // badge is not a copy of the (possibly much wider) source row, so undo
        // that offset and keep the badge just below-right of the pointer.
        div().child(
            div()
                .relative()
                .left(self.cursor_offset.x + px(12.))
                .top(self.cursor_offset.y + px(12.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(colors.border)
                .bg(colors.surface)
                .text_color(colors.surface_foreground)
                .child(self.label.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_names_the_first_path_and_counts_the_rest() {
        let one = DraggedPaths::new(vec!["/tmp/a/report.md".into()]);
        assert_eq!(
            DraggedPathsPreview::new(&one, Point::default()).label,
            "report.md"
        );
        let three = DraggedPaths::new(vec![
            "/tmp/a/report.md".into(),
            "/tmp/b".into(),
            "/tmp/c".into(),
        ]);
        assert_eq!(
            DraggedPathsPreview::new(&three, Point::default()).label,
            "report.md (+2)"
        );
    }
}
