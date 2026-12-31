use std::sync::Arc;

use gpui::{LineLayout, Pixels, ShapedLine, SharedString, TextRun, Window};
use unicode_bidi::Level;

/// A row that was shaped after an invisible direction mark, with the mark taken out again.
struct TurnedRow {
    /// The row with its mark, and the styles it was shaped with.
    marked_text: SharedString,
    runs: Vec<TextRun>,
    /// What the text system returned for them.
    marked: Arc<LineLayout>,
    /// Boxed because a `ShapedLine` keeps its decoration runs inline, kilobytes per row.
    row: Box<ShapedLine>,
}

/// The turned rows of the last draw, kept so that the next one does not split them again.
#[derive(Default)]
pub(in crate::input) struct TurnedRows {
    last: Vec<TurnedRow>,
    current: Vec<TurnedRow>,
}

impl TurnedRows {
    /// Shape a row in `direction`, or in its own for `None`.
    ///
    /// The text system takes the direction from the first strong character of what it is given,
    /// so a row to turn is shaped after an invisible mark, which is taken out again.
    pub(super) fn shape(
        &mut self,
        row: SharedString,
        direction: Option<Level>,
        font_size: Pixels,
        runs: &[TextRun],
        window: &Window,
    ) -> ShapedLine {
        let text_system = window.text_system();
        let mark = match direction {
            Some(level) if level.is_rtl() => "\u{200F}",
            Some(_) => "\u{200E}",
            None => return text_system.shape_line(row, font_size, runs, None),
        };

        let kept = self.last.iter().position(|kept| {
            kept.runs == runs && kept.marked_text.strip_prefix(mark) == Some(row.as_ref())
        });
        let kept = kept.map(|ix| self.last.swap_remove(ix));
        let marked_text = match &kept {
            Some(kept) => kept.marked_text.clone(),
            None => format!("{mark}{row}").into(),
        };
        let mut marked_runs = runs.to_vec();
        if let Some(run) = marked_runs.first_mut() {
            run.len += mark.len();
        }
        let marked = text_system.shape_line(marked_text.clone(), font_size, &marked_runs, None);

        // The text system keeps the layouts of the last draw, and shapes the row again when the
        // font size or the loaded fonts changed. So the same layout means the same row.
        if let Some(kept) = kept.filter(|kept| Arc::ptr_eq(&kept.marked, &marked)) {
            let shaped_line = ShapedLine::clone(&kept.row);
            self.current.push(kept);
            return shaped_line;
        }

        let (before, mut shaped_line) = marked.split_at(mark.len());
        // The split moves the row to start at zero, but the last spaces of a right-to-left
        // row can hang over that edge. Keep the row where it was shaped.
        if let Some(layout) = Arc::get_mut(&mut *shaped_line) {
            layout.width = marked.width;
            for run in &mut layout.runs {
                run.glyphs.translate(0, before.width);
            }
        }
        self.current.push(TurnedRow {
            marked_text,
            runs: runs.to_vec(),
            marked: Arc::clone(&marked),
            row: Box::new(shaped_line.clone()),
        });
        shaped_line
    }

    /// Keep the rows of this draw for the next one, and drop those it did not use.
    pub(super) fn finish_draw(&mut self) {
        self.last = std::mem::take(&mut self.current);
    }

    #[cfg(test)]
    pub(super) fn kept(&self) -> Vec<(String, *const LineLayout)> {
        let rows = self.last.iter();
        rows.map(|kept| (kept.row.text.to_string(), Arc::as_ptr(&**kept.row)))
            .collect()
    }
}
