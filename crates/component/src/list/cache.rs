use std::rc::Rc;

use gpui::{App, Pixels, Size};

use crate::IndexPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowEntry {
    Entry(IndexPath),
    SectionHeader(usize),
    SectionFooter(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct MeasuredEntrySize {
    pub(crate) item_size: Size<Pixels>,
    pub(crate) section_header_size: Size<Pixels>,
    pub(crate) section_footer_size: Size<Pixels>,
}

impl RowEntry {
    #[inline]
    #[allow(unused)]
    pub(crate) fn is_section_header(&self) -> bool {
        matches!(self, RowEntry::SectionHeader(_))
    }

    pub(crate) fn eq_index_path(&self, path: &IndexPath) -> bool {
        match self {
            RowEntry::Entry(index_path) => index_path == path,
            RowEntry::SectionHeader(_) | RowEntry::SectionFooter(_) => false,
        }
    }

    #[allow(unused)]
    pub(crate) fn index(&self) -> IndexPath {
        match self {
            RowEntry::Entry(index_path) => *index_path,
            RowEntry::SectionHeader(ix) => IndexPath::default().section(*ix),
            RowEntry::SectionFooter(ix) => IndexPath::default().section(*ix),
        }
    }

    #[inline]
    #[allow(unused)]
    pub(crate) fn is_section_footer(&self) -> bool {
        matches!(self, RowEntry::SectionFooter(_))
    }

    #[inline]
    pub(crate) fn is_entry(&self) -> bool {
        matches!(self, RowEntry::Entry(_))
    }

    #[inline]
    #[allow(unused)]
    pub(crate) fn section_ix(&self) -> Option<usize> {
        match self {
            RowEntry::SectionHeader(ix) | RowEntry::SectionFooter(ix) => Some(*ix),
            _ => None,
        }
    }
}

/// The heights of items sized one by one, across the sections in display order.
///
/// Items near the view are measured before they are drawn and the rest a few
/// per frame, so a long list opens as fast as a short one. An item not measured
/// yet has the height it had before, or that of the first one measured.
pub(crate) struct ItemHeights {
    heights: Rc<Vec<Pixels>>,
    measured: Vec<bool>,
    /// Every item before this one is measured.
    next: usize,
}

impl ItemHeights {
    pub(crate) fn new(count: usize, estimate: Pixels) -> Self {
        Self {
            heights: Rc::new(vec![estimate; count]),
            measured: vec![false; count],
            next: 0,
        }
    }

    pub(crate) fn heights(&self) -> Rc<Vec<Pixels>> {
        self.heights.clone()
    }

    pub(crate) fn len(&self) -> usize {
        self.heights.len()
    }

    /// Change the number of items; those added take the last item's height.
    pub(crate) fn resize(&mut self, count: usize) {
        if count != self.len() {
            let estimate = self.heights.last().copied().unwrap_or_default();
            Rc::make_mut(&mut self.heights).resize(count, estimate);
            self.measured.resize(count, false);
        }
    }

    /// Measure every item again, keeping the heights as estimates.
    pub(crate) fn invalidate(&mut self) {
        self.measured.fill(false);
        self.next = 0;
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.next == self.len()
    }

    fn measure(&mut self, row: usize, measure: &mut impl FnMut(usize) -> Pixels) -> bool {
        if self.measured[row] {
            return false;
        }
        let height = measure(row);
        self.measured[row] = true;
        if self.heights[row] != height {
            Rc::make_mut(&mut self.heights)[row] = height;
        }
        true
    }

    /// Measure the items within `extent` before and after the top of `row`,
    /// and return how many were not measured yet.
    pub(crate) fn measure_around(
        &mut self,
        row: usize,
        extent: Pixels,
        measure: &mut impl FnMut(usize) -> Pixels,
    ) -> usize {
        let mut count = 0;
        let mut covered = Pixels::ZERO;
        for row in row..self.len() {
            count += self.measure(row, measure) as usize;
            covered += self.heights[row];
            // The list prepares one row past the view.
            if covered - self.heights[row] > extent {
                break;
            }
        }
        covered = Pixels::ZERO;
        for row in (0..row.min(self.len())).rev() {
            if covered > extent {
                break;
            }
            count += self.measure(row, measure) as usize;
            covered += self.heights[row];
        }
        count
    }

    /// Measure the items from `before` above the top of `row` to `after` below
    /// it, again if they were measured, and return how many were not.
    ///
    /// When one has another height than it was measured with, the items beyond
    /// these may have too, so they are to be measured again.
    pub(crate) fn remeasure(
        &mut self,
        row: usize,
        before: Pixels,
        after: Pixels,
        measure: &mut impl FnMut(usize) -> Pixels,
    ) -> usize {
        let items_count = self.len();
        let mut count = 0;
        let mut changed = false;
        let mut measure_again = |ix: usize| {
            let height = self.heights[ix];
            let measured = std::mem::take(&mut self.measured[ix]);
            self.measure(ix, measure);
            count += !measured as usize;
            changed |= measured && self.heights[ix] != height;
            self.heights[ix]
        };

        let mut start = row;
        let mut covered = Pixels::ZERO;
        while start > 0 && covered < before {
            start -= 1;
            covered += measure_again(start);
        }
        let mut end = row;
        covered = Pixels::ZERO;
        while end < items_count && covered <= after {
            covered += measure_again(end);
            end += 1;
        }

        if changed {
            self.invalidate();
            self.measured[start..end].fill(true);
        }
        count
    }

    /// Measure up to `count` of the remaining items, from the first one.
    pub(crate) fn measure_next(
        &mut self,
        mut count: usize,
        measure: &mut impl FnMut(usize) -> Pixels,
    ) {
        while self.next < self.len() {
            if !self.measured[self.next] {
                if count == 0 {
                    return;
                }
                count -= 1;
                self.measure(self.next, measure);
            }
            self.next += 1;
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct RowsCache {
    /// Only have section's that have rows.
    pub(crate) entities: Rc<Vec<RowEntry>>,
    pub(crate) items_count: usize,
    /// The sections, the item is number of rows in each section.
    pub(crate) sections: Rc<Vec<usize>>,
    pub(crate) entries_sizes: Rc<Vec<Size<Pixels>>>,
    measured_size: MeasuredEntrySize,
    /// The height of each item across the sections, when items are measured
    /// one by one; `measured_size.item_size` applies to all of them otherwise.
    item_heights: Option<Rc<Vec<Pixels>>>,
}

impl RowsCache {
    pub(crate) fn get(&self, flatten_ix: usize) -> Option<RowEntry> {
        self.entities.get(flatten_ix).cloned()
    }

    /// Returns the number of flattened rows (Includes header, item, footer).
    pub(crate) fn len(&self) -> usize {
        self.entities.len()
    }

    /// Return the number of items in the cache.
    pub(crate) fn items_count(&self) -> usize {
        self.items_count
    }

    /// Returns the 1-based position of the Entry at `path` among all items,
    /// counting across sections and skipping section headers and footers.
    pub(crate) fn item_position_of(&self, path: &IndexPath) -> Option<usize> {
        let items_count = *self.sections.get(path.section)?;
        if path.row >= items_count {
            return None;
        }

        Some(self.sections.iter().take(path.section).sum::<usize>() + path.row + 1)
    }

    /// Returns the index of the  Entry with given path in the flattened rows.
    pub(crate) fn position_of(&self, path: &IndexPath) -> Option<usize> {
        self.entities
            .iter()
            .position(|p| p.is_entry() && p.eq_index_path(path))
    }

    /// Returns the flattened position of the first item row, skipping section
    /// headers and footers.
    pub(crate) fn first_entry_position(&self) -> Option<usize> {
        self.entities.iter().position(RowEntry::is_entry)
    }

    /// Return prev row, if the row is the first in the first section, goes to the last row.
    ///
    /// Empty rows section are skipped.
    pub(crate) fn prev(&self, path: Option<IndexPath>) -> IndexPath {
        let path = path.unwrap_or_default();
        let Some(pos) = self.position_of(&path) else {
            return self
                .entities
                .iter()
                .rfind(|entry| entry.is_entry())
                .map(|entry| entry.index())
                .unwrap_or_default();
        };

        if let Some(path) = self
            .entities
            .iter()
            .take(pos)
            .rev()
            .find(|entry| entry.is_entry())
            .map(|entry| entry.index())
        {
            path
        } else {
            self.entities
                .iter()
                .rfind(|entry| entry.is_entry())
                .map(|entry| entry.index())
                .unwrap_or_default()
        }
    }

    /// Returns the next row, if the row is the last in the last section, goes to the first row.
    ///
    /// Empty rows section are skipped.
    pub(crate) fn next(&self, path: Option<IndexPath>) -> IndexPath {
        let Some(mut path) = path else {
            return self
                .entities
                .iter()
                .find(|entry| entry.is_entry())
                .map(|entry| entry.index())
                .unwrap_or_default();
        };

        let Some(pos) = self.position_of(&path) else {
            return self
                .entities
                .iter()
                .find(|entry| entry.is_entry())
                .map(|entry| entry.index())
                .unwrap_or_default();
        };

        if let Some(next_path) = self
            .entities
            .iter()
            .skip(pos + 1)
            .find(|entry| entry.is_entry())
            .map(|entry| entry.index())
        {
            path = next_path;
        } else {
            path = self
                .entities
                .iter()
                .find(|entry| entry.is_entry())
                .map(|entry| entry.index())
                .unwrap_or_default()
        }

        path
    }

    pub(crate) fn prepare_if_needed<F>(
        &mut self,
        sections_count: usize,
        measured_size: MeasuredEntrySize,
        item_heights: Option<Rc<Vec<Pixels>>>,
        cx: &App,
        rows_count_f: F,
    ) where
        F: Fn(usize, &App) -> usize,
    {
        let mut new_sections = vec![];
        for section_ix in 0..sections_count {
            new_sections.push(rows_count_f(section_ix, cx));
        }

        let need_update = new_sections != *self.sections
            || self.measured_size != measured_size
            || self.item_heights != item_heights;

        if !need_update {
            return;
        }

        let mut entries_sizes = vec![];
        let mut total_items_count = 0;
        self.measured_size = measured_size;
        self.item_heights = item_heights;
        let item_heights = self.item_heights.clone();
        self.sections = Rc::new(new_sections);
        self.entities = Rc::new(
            self.sections
                .iter()
                .enumerate()
                .flat_map(|(section, items_count)| {
                    let section_start = total_items_count;
                    total_items_count += items_count;
                    let mut children = vec![];
                    if *items_count == 0 {
                        return children;
                    }

                    children.push(RowEntry::SectionHeader(section));
                    entries_sizes.push(measured_size.section_header_size);
                    for row in 0..*items_count {
                        children.push(RowEntry::Entry(IndexPath {
                            section,
                            row,
                            ..Default::default()
                        }));
                        let mut item_size = measured_size.item_size;
                        if let Some(height) = item_heights
                            .as_ref()
                            .and_then(|heights| heights.get(section_start + row))
                        {
                            item_size.height = *height;
                        }
                        entries_sizes.push(item_size);
                    }
                    children.push(RowEntry::SectionFooter(section));
                    entries_sizes.push(measured_size.section_footer_size);
                    children
                })
                .collect(),
        );
        self.entries_sizes = Rc::new(entries_sizes);
        self.items_count = total_items_count;
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::{
        IndexPath,
        list::cache::{RowEntry, RowsCache},
    };

    fn build_entities(sections: &[usize]) -> Vec<RowEntry> {
        sections
            .iter()
            .enumerate()
            .flat_map(|(section, items_count)| {
                let mut children = vec![];
                if *items_count == 0 {
                    return children;
                }

                children.push(RowEntry::SectionHeader(section));
                for row in 0..*items_count {
                    children.push(RowEntry::Entry(IndexPath {
                        section,
                        row,
                        ..Default::default()
                    }));
                }
                children.push(RowEntry::SectionFooter(section));
                children
            })
            .collect()
    }

    #[test]
    fn first_entry_position_skips_section_headers() {
        let mut row_cache = RowsCache::default();
        row_cache.entities = Rc::new(build_entities(&[2]));

        assert_eq!(row_cache.first_entry_position(), Some(1));
    }

    #[test]
    fn next_from_nothing_skips_empty_leading_sections() {
        let mut row_cache = RowsCache::default();
        // The first section is empty, so IndexPath::default() names no row.
        row_cache.sections = Rc::new(vec![0, 2, 1]);
        row_cache.entities = Rc::new(build_entities(&[0, 2, 1]));
        assert_eq!(row_cache.next(None), IndexPath::new(0).section(1));

        // With rows in the first section, next from nothing stays on its first row.
        row_cache.sections = Rc::new(vec![2, 1]);
        row_cache.entities = Rc::new(build_entities(&[2, 1]));
        assert_eq!(row_cache.next(None), IndexPath::default());
    }

    #[test]
    fn test_prev_next() {
        let mut row_cache = RowsCache::default();
        // section 0
        //  row 0
        //  row 1
        // section 1
        //  row 0
        //  row 1
        //  row 2
        //  row 3
        // section 2
        //  row 0
        //  row 1
        //  row 2
        row_cache.sections = Rc::new(vec![2, 4, 3]);
        row_cache.entities = Rc::new(build_entities(&[2, 4, 3]));

        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(0))),
            IndexPath::new(1).section(0)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(1).section(0))),
            IndexPath::new(0).section(1)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(1))),
            IndexPath::new(1).section(1)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(3).section(1))),
            IndexPath::new(0).section(2)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(2))),
            IndexPath::new(1).section(2)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(1).section(2))),
            IndexPath::new(2).section(2)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(2).section(2))),
            IndexPath::new(0).section(0)
        );

        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(0))),
            IndexPath::new(2).section(2)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(1).section(0))),
            IndexPath::new(0).section(0)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(1))),
            IndexPath::new(1).section(0)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(1).section(1))),
            IndexPath::new(0).section(1)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(3).section(1))),
            IndexPath::new(2).section(1)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(2))),
            IndexPath::new(3).section(1)
        );
    }

    #[test]
    fn test_prev_next_with_empty_sections() {
        let mut row_cache = RowsCache::default();
        // section 0: 2 items
        // section 1: 0 items (empty, should be skipped)
        // section 2: 3 items
        // section 3: 0 items (empty, should be skipped)
        // section 4: 1 item
        row_cache.sections = Rc::new(vec![2, 0, 3, 0, 1]);
        row_cache.entities = Rc::new(build_entities(&[2, 0, 3, 0, 1]));

        // Test next: should skip empty sections
        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(0))),
            IndexPath::new(1).section(0)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(1).section(0))),
            IndexPath::new(0).section(2) // Skip section 1 (empty)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(2))),
            IndexPath::new(1).section(2)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(2).section(2))),
            IndexPath::new(0).section(4) // Skip section 3 (empty)
        );
        assert_eq!(
            row_cache.next(Some(IndexPath::new(0).section(4))),
            IndexPath::new(0).section(0) // Wrap around to first item
        );

        // Test prev: should skip empty sections
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(0))),
            IndexPath::new(0).section(4) // Wrap around to last item, skip empty sections
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(2))),
            IndexPath::new(1).section(0) // Skip section 1 (empty)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(0).section(4))),
            IndexPath::new(2).section(2) // Skip section 3 (empty)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(1).section(2))),
            IndexPath::new(0).section(2)
        );
        assert_eq!(
            row_cache.prev(Some(IndexPath::new(2).section(2))),
            IndexPath::new(1).section(2)
        );
    }
}
