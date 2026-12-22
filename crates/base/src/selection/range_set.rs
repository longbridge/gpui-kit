use std::ops::Range;

/// Sorted, disjoint, non-adjacent half-open ranges of row indexes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RangeSet {
    ranges: Vec<Range<usize>>,
    len: usize,
}

impl RangeSet {
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }

    pub(crate) fn clear(&mut self) {
        self.ranges.clear();
        self.len = 0;
    }

    pub(crate) fn contains(&self, row: usize) -> bool {
        let ix = self.ranges.partition_point(|r| r.end <= row);
        self.ranges.get(ix).is_some_and(|r| r.start <= row)
    }

    /// The number of members inside `range`.
    pub(crate) fn count_in(&self, range: Range<usize>) -> usize {
        if range.is_empty() {
            return 0;
        }
        let mut ix = self.ranges.partition_point(|r| r.end <= range.start);
        let mut count = 0;
        while let Some(r) = self.ranges.get(ix)
            && r.start < range.end
        {
            count += r.end.min(range.end) - r.start.max(range.start);
            ix += 1;
        }
        count
    }

    /// Adds `range`, returning how many rows were not already members.
    pub(crate) fn insert(&mut self, range: Range<usize>) -> usize {
        if range.is_empty() {
            return 0;
        }
        // Ranges in `lo..hi` overlap or touch `range` and merge into it.
        let lo = self.ranges.partition_point(|r| r.end < range.start);
        let hi = self.ranges.partition_point(|r| r.start <= range.end);
        if lo == hi {
            self.len += range.len();
            self.ranges.insert(lo, range);
            return range_len(&self.ranges[lo]);
        }
        let start = range.start.min(self.ranges[lo].start);
        let end = range.end.max(self.ranges[hi - 1].end);
        let covered: usize = self.ranges[lo..hi].iter().map(range_len).sum();
        let added = (end - start) - covered;
        self.ranges[lo] = start..end;
        self.ranges.drain(lo + 1..hi);
        self.len += added;
        added
    }

    /// Removes `range`, returning how many members it held.
    pub(crate) fn remove(&mut self, range: Range<usize>) -> usize {
        if range.is_empty() {
            return 0;
        }
        let lo = self.ranges.partition_point(|r| r.end <= range.start);
        let hi = self.ranges.partition_point(|r| r.start < range.end);
        if lo >= hi {
            return 0;
        }
        let removed: usize = self.ranges[lo..hi]
            .iter()
            .map(|r| r.end.min(range.end) - r.start.max(range.start))
            .sum();
        let first_start = self.ranges[lo].start;
        let last_end = self.ranges[hi - 1].end;
        let left = (first_start < range.start).then_some(first_start..range.start);
        let right = (last_end > range.end).then_some(range.end..last_end);
        self.ranges.splice(lo..hi, left.into_iter().chain(right));
        self.len -= removed;
        removed
    }

    pub(crate) fn truncate(&mut self, end: usize) -> usize {
        self.remove(end..usize::MAX)
    }
}

fn range_len(range: &Range<usize>) -> usize {
    range.end - range.start
}

#[cfg(test)]
mod tests {
    use super::RangeSet;

    #[test]
    fn test_insert_merges_and_remove_splits() {
        let mut set = RangeSet::default();
        assert_eq!(set.insert(10..20), 10);
        assert_eq!(set.insert(30..40), 10);
        assert_eq!(set.insert(20..30), 10, "adjacent ranges merge");
        assert_eq!(set.ranges(), &[10..40]);
        assert_eq!(set.insert(5..45), 10);
        assert_eq!(set.ranges(), &[5..45]);

        assert_eq!(set.remove(20..25), 5);
        assert_eq!(set.ranges(), &[5..20, 25..45]);
        assert_eq!(set.count_in(15..30), 10);
        assert!(set.contains(19) && !set.contains(20) && set.contains(25));

        assert_eq!(set.remove(0..100), 35);
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
    }
}
