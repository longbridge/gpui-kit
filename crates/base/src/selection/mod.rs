//! Selection state shared by lists, tables and trees: the selected items, the
//! anchor a range starts from, and the lead that keyboard focus sits on.

mod range_set;

use std::{cell::Cell, mem, ops::Range};

use gpui::{Context, EventEmitter, SharedString};
use rustc_hash::FxHashSet;

use range_set::RangeSet;

type KeyHashSet = FxHashSet<SelectionKey>;

/// A stable identity of a selectable item, independent of its current row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SelectionKey(KeyRepr);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum KeyRepr {
    Index(usize),
    Id(u64),
    Name(SharedString),
}

impl From<usize> for SelectionKey {
    fn from(index: usize) -> Self {
        Self(KeyRepr::Index(index))
    }
}

impl From<u64> for SelectionKey {
    fn from(id: u64) -> Self {
        Self(KeyRepr::Id(id))
    }
}

impl From<SharedString> for SelectionKey {
    fn from(name: SharedString) -> Self {
        Self(KeyRepr::Name(name))
    }
}

impl From<&'static str> for SelectionKey {
    fn from(name: &'static str) -> Self {
        Self(KeyRepr::Name(SharedString::new_static(name)))
    }
}

/// Emits [`SelectionChange`] for one list, table or tree state.
///
/// Get it from the state's `selection_events()` and subscribe to it.
#[derive(Debug)]
pub struct SelectionEvents {
    _private: (),
}

impl SelectionEvents {
    #[doc(hidden)]
    pub fn new() -> Self {
        Self { _private: () }
    }

    #[doc(hidden)]
    pub fn emit_change(&mut self, cx: &mut Context<Self>) {
        cx.emit(SelectionChange { _private: () });
    }
}

impl EventEmitter<SelectionChange> for SelectionEvents {}

/// The multiple selection of a list, table or tree changed.
///
/// Read the new selection from the state in the subscription callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionChange {
    _private: (),
}

/// The rows a [`SelectionModel`] selects from, in display order.
#[doc(hidden)]
pub trait SelectionSource {
    fn row_count(&self) -> usize;

    /// Must be O(1) and allocation free. Only called on a keyed model.
    fn row_key(&self, row: usize) -> Option<SelectionKey>;
}

/// Selection behavior shared by `Tree`, `Table` and `List`.
///
/// Every mutating method returns whether the selection, anchor or lead
/// changed, so callers emit no event and skip `notify` otherwise.
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct SelectionModel {
    keyed: bool,
    storage: Storage,
    anchor: Option<Endpoint>,
    lead: Option<Endpoint>,
    /// Set when the data changed and `Endpoint::row` may be out of date.
    rows_stale: bool,
    total: usize,
}

#[derive(Clone, Debug)]
struct Endpoint {
    key: SelectionKey,
    row: usize,
}

#[derive(Clone, Debug)]
enum Storage {
    /// The selection is the lead, or nothing.
    Single {
        selected: bool,
    },
    Indexes(IndexSelection),
    Keys(KeySelection),
}

impl Default for Storage {
    fn default() -> Self {
        Self::Single { selected: false }
    }
}

/// Selection = `base` ∪ `range`. The Shift range is kept apart so moving the
/// lead touches only the rows between the old and new lead.
#[derive(Clone, Debug, Default)]
struct IndexSelection {
    base: RowSet,
    range: Option<Range<usize>>,
    /// Rows of `range` also in `base`.
    overlap: usize,
}

#[derive(Clone, Debug)]
struct KeySelection {
    base: KeySet,
    range: Option<KeyRange>,
    /// How many keys listed in `base` belong to current rows. The others
    /// belong to items filtered out or removed, and stay so those items keep
    /// their state when they come back. `None` after the rows changed, until
    /// the next read counts them.
    present: Cell<Option<usize>>,
}

impl Default for KeySelection {
    fn default() -> Self {
        Self {
            base: KeySet::default(),
            range: None,
            present: Cell::new(Some(0)),
        }
    }
}

#[derive(Clone, Debug)]
struct KeyRange {
    rows: Range<usize>,
    /// Lists the rows outside `rows` instead only while `base.all`: committed
    /// into a partial base, it would select rows added later.
    keys: KeySet,
    /// Rows of `rows` also in the base.
    overlap: usize,
}

/// Rows, or with `all` every row except those listed.
#[derive(Clone, Debug, Default)]
struct RowSet {
    all: bool,
    rows: RangeSet,
}

/// Keys, or with `all` every key except those listed.
#[derive(Clone, Debug, Default)]
struct KeySet {
    all: bool,
    keys: KeyHashSet,
}

impl RowSet {
    fn contains(&self, row: usize) -> bool {
        self.rows.contains(row) != self.all
    }

    fn len(&self, total: usize) -> usize {
        if self.all {
            total.saturating_sub(self.rows.len())
        } else {
            self.rows.len()
        }
    }

    fn count_in(&self, range: Range<usize>) -> usize {
        let listed = self.rows.count_in(range.clone());
        if self.all {
            range.len() - listed
        } else {
            listed
        }
    }

    fn insert(&mut self, range: Range<usize>) {
        if self.all {
            self.rows.remove(range);
        } else {
            self.rows.insert(range);
        }
    }

    fn remove(&mut self, range: Range<usize>) {
        if self.all {
            self.rows.insert(range);
        } else {
            self.rows.remove(range);
        }
    }

    /// Whether nothing is selected now or would be once rows are added.
    fn is_cleared(&self) -> bool {
        !self.all && self.rows.is_empty()
    }

    fn clear(&mut self) {
        self.all = false;
        self.rows.clear();
    }

    fn fill(&mut self) {
        self.all = true;
        self.rows.clear();
    }
}

impl KeySet {
    fn contains(&self, key: &SelectionKey) -> bool {
        self.keys.contains(key) != self.all
    }

    fn insert(&mut self, key: SelectionKey) -> bool {
        if self.all {
            self.keys.remove(&key)
        } else {
            self.keys.insert(key)
        }
    }

    fn remove(&mut self, key: SelectionKey) -> bool {
        if self.all {
            self.keys.insert(key)
        } else {
            self.keys.remove(&key)
        }
    }

    fn is_cleared(&self) -> bool {
        !self.all && self.keys.is_empty()
    }

    fn clear(&mut self) {
        self.all = false;
        self.keys.clear();
    }

    fn fill(&mut self) {
        self.all = true;
        self.keys.clear();
    }

    fn union(&mut self, other: KeySet) {
        match (self.all, other.all) {
            (false, false) => self.keys.extend(other.keys),
            (true, false) => {
                for key in &other.keys {
                    self.keys.remove(key);
                }
            }
            (false, true) => {
                let mut excluded = other.keys;
                excluded.retain(|key| !self.keys.contains(key));
                self.keys = excluded;
                self.all = true;
            }
            (true, true) => {
                if self.keys.len() <= other.keys.len() {
                    self.keys.retain(|key| other.keys.contains(key));
                } else {
                    let mut excluded = other.keys;
                    excluded.retain(|key| self.keys.contains(key));
                    self.keys = excluded;
                }
            }
        }
    }
}

impl SelectionModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows more than one selected item.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.set_multiple(multiple);
        self
    }

    /// Identifies items by [`SelectionSource::row_key`] instead of their row.
    pub fn keyed(mut self, keyed: bool) -> Self {
        let multiple = self.is_multiple();
        self.keyed = keyed;
        self.storage = Storage::default();
        self.set_multiple(multiple);
        self
    }

    pub fn is_multiple(&self) -> bool {
        !matches!(self.storage, Storage::Single { .. })
    }

    pub fn is_keyed(&self) -> bool {
        self.keyed
    }

    /// The number of selected rows, always `selected_rows(source).len()`.
    /// O(1), except the first count after [`Self::invalidate_rows`] on a
    /// keyed selection, which reads every key once.
    pub fn selected_count(&self, source: &impl SelectionSource) -> usize {
        if let Storage::Single { selected: true } = self.storage
            && self.rows_stale
        {
            return usize::from(!self.selected_rows(source).is_empty());
        }
        self.count_present(source);
        self.count()
    }

    pub fn is_empty(&self, source: &impl SelectionSource) -> bool {
        self.selected_count(source) == 0
    }

    pub fn anchor(&self) -> Option<&SelectionKey> {
        self.anchor.as_ref().map(|endpoint| &endpoint.key)
    }

    pub fn lead(&self) -> Option<&SelectionKey> {
        self.lead.as_ref().map(|endpoint| &endpoint.key)
    }

    pub fn anchor_row(&mut self, source: &impl SelectionSource) -> Option<usize> {
        self.resolve_rows(source);
        self.anchor.as_ref().map(|endpoint| endpoint.row)
    }

    pub fn lead_row(&mut self, source: &impl SelectionSource) -> Option<usize> {
        self.resolve_rows(source);
        self.lead.as_ref().map(|endpoint| endpoint.row)
    }

    pub fn contains(&self, key: &SelectionKey) -> bool {
        match &self.storage {
            Storage::Single { selected } => *selected && self.lead() == Some(key),
            Storage::Indexes(selection) => match key.0 {
                KeyRepr::Index(row) => row < self.total && selection.contains(row),
                _ => false,
            },
            Storage::Keys(selection) => selection.contains(key),
        }
    }

    /// The per-row check used while painting. `key` is only called on a
    /// keyed multiple selection, or a single one whose rows are stale. A
    /// keyed selection decides by key, so it stays right when rows move
    /// before [`Self::invalidate_rows`].
    pub fn is_row_selected(&self, row: usize, key: impl FnOnce() -> Option<SelectionKey>) -> bool {
        if self.is_multiple() && row >= self.total {
            return false;
        }
        match &self.storage {
            Storage::Single { selected: false } => false,
            Storage::Single { selected: true } => {
                let Some(lead) = &self.lead else {
                    return false;
                };
                if self.rows_stale {
                    key().is_some_and(|key| key == lead.key)
                } else {
                    lead.row == row
                }
            }
            Storage::Indexes(selection) => selection.contains(row),
            Storage::Keys(selection) => {
                selection.contains(&key().unwrap_or(SelectionKey::from(row)))
            }
        }
    }

    /// The selected rows in display order: O(selected) without keys, one pass
    /// over the rows with them or after selecting all.
    pub fn selected_rows(&self, source: &impl SelectionSource) -> Vec<usize> {
        let total = source.row_count();
        match &self.storage {
            Storage::Single { selected: false } => Vec::new(),
            Storage::Single { selected: true } => {
                if !self.rows_stale {
                    return self.lead.iter().map(|lead| lead.row).collect();
                }
                (0..total)
                    .find(|&row| self.contains(&self.key_of(row, source)))
                    .into_iter()
                    .collect()
            }
            Storage::Indexes(selection) if selection.base.all => {
                (0..total).filter(|&row| selection.contains(row)).collect()
            }
            Storage::Indexes(selection) => {
                let mut rows = selection.base.rows.clone();
                if let Some(range) = &selection.range {
                    rows.insert(range.clone());
                }
                rows.ranges().iter().cloned().flatten().collect()
            }
            Storage::Keys(_) => (0..total)
                .filter(|&row| self.is_row_selected(row, || Some(self.key_of(row, source))))
                .collect(),
        }
    }

    /// Plain click or arrow key: selects only `row`, which becomes anchor and
    /// lead.
    pub fn select_only(&mut self, row: usize, source: &impl SelectionSource) -> bool {
        self.total = source.row_count();
        let key = self.key_of(row, source);
        let unchanged = self.selected_count(source) == 1
            && self.is_row_selected(row, || Some(key.clone()))
            && self.anchor() == Some(&key)
            && self.lead() == Some(&key);
        match &mut self.storage {
            Storage::Single { selected } => *selected = true,
            Storage::Indexes(selection) => {
                selection.base.clear();
                selection.range = Some(row..row + 1);
                selection.overlap = 0;
            }
            Storage::Keys(selection) => {
                selection.clear_base();
                let mut keys = selection
                    .range
                    .take()
                    .map(|range| range.keys)
                    .unwrap_or_default();
                keys.clear();
                keys.insert(key.clone());
                selection.range = Some(KeyRange {
                    rows: row..row + 1,
                    keys,
                    overlap: 0,
                });
            }
        }
        self.set_endpoints(row, key);
        !unchanged
    }

    /// Secondary-click: flips `row`, which becomes anchor and lead.
    pub fn toggle(&mut self, row: usize, source: &impl SelectionSource) -> bool {
        if !self.is_multiple() {
            return self.select_only(row, source);
        }
        self.total = source.row_count();
        self.commit_range();
        let key = self.key_of(row, source);
        match &mut self.storage {
            Storage::Single { .. } => unreachable!(),
            Storage::Indexes(selection) => {
                if selection.base.contains(row) {
                    selection.base.remove(row..row + 1);
                } else {
                    selection.base.insert(row..row + 1);
                }
            }
            Storage::Keys(selection) => {
                let selected = !selection.base.contains(&key);
                selection.set_selected(key.clone(), selected);
            }
        }
        self.set_endpoints(row, key);
        true
    }

    /// Shift-click or Shift+arrow: selects anchor..=`row`, replacing the rest
    /// of the selection or, with `additive` (secondary+Shift), adding to it.
    /// `row` becomes the lead; the anchor stays.
    ///
    /// Moving the lead d rows costs O(log r) without keys and O(d) key reads
    /// with them, O(min(d, n − d)) after selecting all unless an exclusion is
    /// filtered out; one Shift+arrow step reads one key. The first call after
    /// [`Self::invalidate_rows`] on a keyed selection also reads every key
    /// once.
    pub fn extend_to(&mut self, row: usize, additive: bool, source: &impl SelectionSource) -> bool {
        if !self.is_multiple() {
            return self.select_only(row, source);
        }
        self.total = source.row_count();
        let mut changed = self.resolve_rows(source);
        self.count_present(source);
        let key = self.key_of(row, source);
        let anchor_row = match &self.anchor {
            Some(anchor) => anchor.row,
            None => {
                self.anchor = Some(Endpoint {
                    key: key.clone(),
                    row,
                });
                changed = true;
                row
            }
        };
        let rows = anchor_row.min(row)..anchor_row.max(row) + 1;
        let total = self.total;
        changed |= match &mut self.storage {
            Storage::Single { .. } => unreachable!(),
            Storage::Indexes(selection) => selection.extend(anchor_row, rows, additive, total),
            Storage::Keys(selection) => {
                selection.extend(anchor_row, rows, additive, total, |row| {
                    source.row_key(row).unwrap_or(SelectionKey::from(row))
                })
            }
        };
        if self.lead() != Some(&key) {
            changed = true;
        }
        self.lead = Some(Endpoint { key, row });
        changed
    }

    /// Secondary+A, in O(1) but for the count after a data change, see
    /// [`Self::selected_count`]. Rows added later are selected too, until a
    /// click, a replacing Shift range or `clear` replaces the selection.
    /// Returns whether a row was not selected before.
    pub fn select_all(&mut self, source: &impl SelectionSource) -> bool {
        self.total = source.row_count();
        // Counts cover only current rows, so this ignores keys of rows
        // filtered out or removed, whether they were selected or not.
        let unchanged = self.selected_count(source) == self.total;
        match &mut self.storage {
            Storage::Single { .. } => return false,
            Storage::Indexes(selection) => {
                selection.base.fill();
                selection.range = None;
                selection.overlap = 0;
            }
            Storage::Keys(selection) => {
                selection.base.fill();
                selection.present.set(Some(0));
                selection.range = None;
            }
        }
        !unchanged
    }

    /// Empties the selection; the anchor and lead stay for the next Shift.
    pub fn clear(&mut self, source: &impl SelectionSource) -> bool {
        let unchanged = self.is_empty(source);
        match &mut self.storage {
            Storage::Single { selected } => *selected = false,
            Storage::Indexes(selection) => {
                selection.base.clear();
                selection.range = None;
                selection.overlap = 0;
            }
            Storage::Keys(selection) => {
                selection.clear_base();
                selection.range = None;
            }
        }
        !unchanged
    }

    /// Empties the selection and forgets the anchor and lead, for when rows
    /// no longer point at the items they did.
    pub fn reset(&mut self, source: &impl SelectionSource) -> bool {
        let changed = self.clear(source) || self.anchor.is_some() || self.lead.is_some();
        self.anchor = None;
        self.lead = None;
        self.rows_stale = false;
        changed
    }

    /// Replaces the selection; the first row becomes the anchor and the last
    /// the lead. A single selection keeps the last row.
    pub fn select_rows(
        &mut self,
        rows: impl IntoIterator<Item = usize>,
        source: &impl SelectionSource,
    ) -> bool {
        self.total = source.row_count();
        let total = self.total;
        let rows = rows.into_iter().filter(|&row| row < total);
        if !self.is_multiple() {
            return match rows.last() {
                Some(row) => self.select_only(row, source),
                None => self.clear(source),
            };
        }
        let mut first = None;
        let mut last = None;
        let mut unchanged = true;
        let mut storage = match &self.storage {
            Storage::Indexes(_) => Storage::Indexes(IndexSelection::default()),
            _ => Storage::Keys(KeySelection::default()),
        };
        for row in rows {
            let key = self.key_of(row, source);
            unchanged &= self.is_row_selected(row, || Some(key.clone()));
            match &mut storage {
                Storage::Indexes(selection) => selection.base.insert(row..row + 1),
                Storage::Keys(selection) => selection.set_selected(key.clone(), true),
                Storage::Single { .. } => unreachable!(),
            }
            first.get_or_insert((row, key.clone()));
            last = Some((row, key));
        }
        let before = self.selected_count(source);
        self.storage = storage;
        unchanged &= before == self.count();
        if let (Some((anchor_row, anchor_key)), Some((lead_row, lead_key))) = (first, last) {
            unchanged &= self.anchor() == Some(&anchor_key) && self.lead() == Some(&lead_key);
            self.anchor = Some(Endpoint {
                key: anchor_key,
                row: anchor_row,
            });
            self.lead = Some(Endpoint {
                key: lead_key,
                row: lead_row,
            });
            self.rows_stale = false;
        }
        !unchanged
    }

    /// Switches between one and many selected items. Leaving multiple keeps
    /// the lead when it was selected.
    pub fn set_multiple(&mut self, multiple: bool) -> bool {
        if multiple == self.is_multiple() {
            return false;
        }
        let before = self.count();
        let lead_selected = self
            .lead
            .as_ref()
            .is_some_and(|lead| self.contains(&lead.key));
        self.storage = if !multiple {
            Storage::Single {
                selected: lead_selected,
            }
        } else if self.keyed {
            let mut selection = KeySelection::default();
            if let Some(lead) = self.lead.as_ref().filter(|_| lead_selected) {
                selection.set_selected(lead.key.clone(), true);
                if self.rows_stale {
                    // The lead may be gone; the next read counts it.
                    selection.present.set(None);
                }
            }
            Storage::Keys(selection)
        } else {
            let mut selection = IndexSelection::default();
            if let Some(lead) = self.lead.as_ref().filter(|_| lead_selected) {
                selection.base.insert(lead.row..lead.row + 1);
            }
            Storage::Indexes(selection)
        };
        before != self.count()
    }

    /// Switches between identifying items by row and by key, converting the
    /// selection: O(stored rows) into keys, one pass over the rows out of
    /// them.
    pub fn set_keyed(&mut self, keyed: bool, source: &impl SelectionSource) -> bool {
        if keyed == self.keyed {
            return false;
        }
        self.total = source.row_count();
        let mut changed = self.resolve_rows(source);
        self.count_present(source);
        self.commit_range();
        let before = self.count();
        let total = self.total;
        let key = |row| source.row_key(row).unwrap_or(SelectionKey::from(row));
        self.storage = match mem::take(&mut self.storage) {
            Storage::Single { selected } => Storage::Single { selected },
            Storage::Indexes(selection) => {
                let mut base = KeySet {
                    all: selection.base.all,
                    keys: KeyHashSet::default(),
                };
                for range in selection.base.rows.ranges() {
                    base.keys.extend(range.clone().map(key));
                }
                Storage::Keys(KeySelection {
                    present: Cell::new(Some(base.keys.len())),
                    base,
                    range: None,
                })
            }
            Storage::Keys(selection) => {
                let mut base = RowSet {
                    all: selection.base.all,
                    rows: RangeSet::default(),
                };
                for row in 0..total {
                    if selection.base.keys.contains(&key(row)) {
                        base.rows.insert(row..row + 1);
                    }
                }
                Storage::Indexes(IndexSelection {
                    base,
                    range: None,
                    overlap: 0,
                })
            }
        };
        self.keyed = keyed;
        for endpoint in [&mut self.anchor, &mut self.lead].into_iter().flatten() {
            endpoint.key = if keyed {
                key(endpoint.row)
            } else {
                SelectionKey::from(endpoint.row)
            };
        }
        changed |= before != self.count();
        changed
    }

    /// Call after the rows were sorted, filtered, added or removed. Without
    /// keys the selection stays at its rows and is cut to `row_count`; with
    /// keys it follows its items, and their rows are found on the next
    /// [`Self::resolve_rows`]. Keys of items no longer among the rows stay,
    /// so those items are selected again when they come back.
    ///
    /// With keys, returns whether anything is selected, as the selected rows
    /// may have moved; without, whether the selection, anchor or lead
    /// changed.
    pub fn invalidate_rows(&mut self, row_count: usize) -> bool {
        self.commit_range();
        if self.keyed {
            self.total = row_count;
            self.rows_stale = self.anchor.is_some() || self.lead.is_some();
            return match &self.storage {
                Storage::Single { selected } => *selected,
                Storage::Indexes(_) => unreachable!(),
                Storage::Keys(selection) => {
                    let has_keys = !selection.base.keys.is_empty();
                    // Counted again on the next read.
                    selection.present.set((!has_keys).then_some(0));
                    has_keys || selection.base.all
                }
            };
        }
        let before = (self.count(), self.anchor.is_some(), self.lead.is_some());
        self.total = row_count;
        self.anchor = self.anchor.take().filter(|anchor| anchor.row < row_count);
        self.lead = self.lead.take().filter(|lead| lead.row < row_count);
        match &mut self.storage {
            Storage::Single { selected } => *selected &= self.lead.is_some(),
            Storage::Indexes(selection) => {
                selection.base.rows.truncate(row_count);
            }
            Storage::Keys(_) => {}
        }
        before != (self.count(), self.anchor.is_some(), self.lead.is_some())
    }

    /// Finds the rows of the anchor and lead after
    /// [`Self::invalidate_rows`], in one pass that stops once both are
    /// found. Returns whether either item was gone.
    pub fn resolve_rows(&mut self, source: &impl SelectionSource) -> bool {
        if !self.rows_stale {
            return false;
        }
        self.rows_stale = false;
        let mut anchor = self.anchor.take();
        let mut lead = self.lead.take();
        let mut anchor_found = anchor.is_none();
        let mut lead_found = lead.is_none();
        for row in 0..source.row_count() {
            if anchor_found && lead_found {
                break;
            }
            let key = self.key_of(row, source);
            if let Some(anchor) = anchor
                .as_mut()
                .filter(|anchor| !anchor_found && anchor.key == key)
            {
                anchor.row = row;
                anchor_found = true;
            }
            if let Some(lead) = lead.as_mut().filter(|lead| !lead_found && lead.key == key) {
                lead.row = row;
                lead_found = true;
            }
        }
        let changed = !anchor_found || !lead_found;
        self.anchor = anchor.filter(|_| anchor_found);
        self.lead = lead.filter(|_| lead_found);
        if let Storage::Single { selected } = &mut self.storage {
            *selected &= self.lead.is_some();
        }
        changed
    }

    /// The selected count, once the keys of a keyed selection were counted.
    fn count(&self) -> usize {
        match &self.storage {
            Storage::Single { selected } => usize::from(*selected),
            Storage::Indexes(selection) => selection.count(self.total),
            Storage::Keys(selection) => selection.count(self.total),
        }
    }

    /// Counts the stored keys that belong to current rows, once after the
    /// rows changed: one pass over the rows.
    fn count_present(&self, source: &impl SelectionSource) {
        let Storage::Keys(selection) = &self.storage else {
            return;
        };
        if selection.present.get().is_some() {
            return;
        }
        let keys = &selection.base.keys;
        let present = (0..self.total.min(source.row_count()))
            .filter(|&row| keys.contains(&self.key_of(row, source)))
            .count();
        selection.present.set(Some(present));
    }

    fn key_of(&self, row: usize, source: &impl SelectionSource) -> SelectionKey {
        if self.keyed {
            source.row_key(row).unwrap_or(SelectionKey::from(row))
        } else {
            SelectionKey::from(row)
        }
    }

    fn set_endpoints(&mut self, row: usize, key: SelectionKey) {
        self.anchor = Some(Endpoint {
            key: key.clone(),
            row,
        });
        self.lead = Some(Endpoint { key, row });
        self.rows_stale = false;
    }

    /// Folds the active Shift range into the base selection.
    fn commit_range(&mut self) {
        match &mut self.storage {
            Storage::Single { .. } => {}
            Storage::Indexes(selection) => {
                if let Some(range) = selection.range.take() {
                    selection.base.insert(range);
                    selection.overlap = 0;
                }
            }
            Storage::Keys(selection) => {
                if let Some(range) = selection.range.take() {
                    let count = selection.count_with(Some(&range), self.total);
                    selection.base.union(range.keys);
                    // The range holds only current rows, so the count is the
                    // same and tells how many listed keys are current.
                    if selection.present.get().is_some() {
                        let present = if selection.base.all {
                            self.total.saturating_sub(count)
                        } else {
                            count
                        };
                        selection.present.set(Some(present));
                    }
                }
            }
        }
    }
}

/// Whether the selection is the same before and after moving a Shift range
/// from `old` to `new`, given how many rows of each lie outside the base.
/// Both ranges hold the anchor, so one contains the other or they share only
/// the anchor row.
fn same_range_selection(
    old: &Range<usize>,
    old_outside: usize,
    new: &Range<usize>,
    new_outside: usize,
    anchor_outside: impl FnOnce() -> bool,
) -> bool {
    if old_outside != new_outside {
        return false;
    }
    if old.is_empty() || contains_range(old, new) || contains_range(new, old) {
        return true;
    }
    new_outside == usize::from(anchor_outside())
}

fn contains_range(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

impl IndexSelection {
    fn count(&self, total: usize) -> usize {
        self.base.len(total) + self.range.as_ref().map_or(0, |range| range.len()) - self.overlap
    }

    fn contains(&self, row: usize) -> bool {
        self.range
            .as_ref()
            .is_some_and(|range| range.contains(&row))
            || self.base.contains(row)
    }

    fn extend(
        &mut self,
        anchor_row: usize,
        rows: Range<usize>,
        additive: bool,
        total: usize,
    ) -> bool {
        let old = self.range.take().unwrap_or(anchor_row..anchor_row);
        if !additive && !self.base.is_cleared() {
            let overlap = self.base.count_in(rows.clone());
            let unchanged = self.count_with(&old, total) == rows.len()
                && overlap == self.base.len(total)
                && contains_range(&rows, &old);
            self.base.clear();
            self.overlap = 0;
            self.range = Some(rows);
            return !unchanged;
        }
        let old_outside = old.len() - self.overlap;
        for piece in difference(&rows, &old) {
            self.overlap += self.base.count_in(piece);
        }
        for piece in difference(&old, &rows) {
            self.overlap -= self.base.count_in(piece);
        }
        let new_outside = rows.len() - self.overlap;
        let unchanged = same_range_selection(&old, old_outside, &rows, new_outside, || {
            !self.base.contains(anchor_row)
        });
        self.range = Some(rows);
        !unchanged
    }

    fn count_with(&self, old: &Range<usize>, total: usize) -> usize {
        self.base.len(total) + old.len() - self.overlap
    }
}

impl KeySelection {
    fn count(&self, total: usize) -> usize {
        self.count_with(self.range.as_ref(), total)
    }

    fn count_with(&self, range: Option<&KeyRange>, total: usize) -> usize {
        self.base_len(total) + range.map_or(0, KeyRange::outside)
    }

    /// The current rows in the base.
    fn base_len(&self, total: usize) -> usize {
        let present = self.present();
        if self.base.all {
            total.saturating_sub(present)
        } else {
            present
        }
    }

    fn present(&self) -> usize {
        self.present.get().unwrap_or_else(|| {
            debug_assert!(false, "keys read before they were counted");
            self.base.keys.len()
        })
    }

    /// Whether every listed key belongs to a current row, so a set listing
    /// the rows outside a range stands for exactly the rows inside it.
    fn lists_only_current_keys(&self) -> bool {
        self.present.get() == Some(self.base.keys.len())
    }

    fn clear_base(&mut self) {
        self.base.clear();
        self.present.set(Some(0));
    }

    /// Selects or deselects the key of a current row in the base.
    fn set_selected(&mut self, key: SelectionKey, selected: bool) {
        let listed = self.base.keys.len();
        if selected {
            self.base.insert(key);
        } else {
            self.base.remove(key);
        }
        if let Some(present) = self.present.get() {
            let present = match self.base.keys.len().cmp(&listed) {
                std::cmp::Ordering::Greater => present + 1,
                std::cmp::Ordering::Less => present.saturating_sub(1),
                std::cmp::Ordering::Equal => present,
            };
            self.present.set(Some(present));
        }
    }

    fn contains(&self, key: &SelectionKey) -> bool {
        self.range
            .as_ref()
            .is_some_and(|range| range.keys.contains(key))
            || self.base.contains(key)
    }

    fn extend(
        &mut self,
        anchor_row: usize,
        rows: Range<usize>,
        additive: bool,
        total: usize,
        key: impl Fn(usize) -> SelectionKey,
    ) -> bool {
        let old = self.range.take();
        let old_rows = old
            .as_ref()
            .map_or(anchor_row..anchor_row, |range| range.rows.clone());
        let old_outside = old.as_ref().map_or(0, KeyRange::outside);
        let base_len = self.base_len(total);

        if !additive && !self.base.is_cleared() {
            let count = base_len + old_outside;
            let range = KeyRange::build(
                rows,
                old.map(|range| range.keys),
                &self.base,
                None,
                total,
                &key,
            );
            let unchanged = count == range.rows.len()
                && range.overlap == base_len
                && contains_range(&range.rows, &old_rows);
            self.clear_base();
            self.range = Some(KeyRange {
                overlap: 0,
                ..range
            });
            return !unchanged;
        }

        // Listing the rows outside the range would also take in the keys of
        // items filtered out or removed, so it needs a base without them.
        let complement = (self.base.all && self.lists_only_current_keys()).then_some(base_len);
        let delta: usize = difference(&rows, &old_rows)
            .chain(difference(&old_rows, &rows))
            .map(|piece| piece.len())
            .sum();
        let span = rows.len();
        let build_cost = if complement.is_some() {
            span.min(total.saturating_sub(span))
        } else {
            span
        };
        let rebuild_cost = old.as_ref().map_or(0, |range| range.keys.keys.len()) + build_cost;
        let range = match old {
            Some(mut range) if delta <= rebuild_cost => {
                // Counted only when the key actually enters or leaves, so
                // the overlap stays exact even if rows moved meanwhile.
                for row in difference(&rows, &old_rows).flatten() {
                    let key = key(row);
                    let in_base = self.base.contains(&key);
                    if range.keys.insert(key) && in_base {
                        range.overlap += 1;
                    }
                }
                for row in difference(&old_rows, &rows).flatten() {
                    let key = key(row);
                    let in_base = self.base.contains(&key);
                    if range.keys.remove(key) && in_base {
                        range.overlap = range.overlap.saturating_sub(1);
                    }
                }
                range.rows = rows;
                range
            }
            old => KeyRange::build(
                rows,
                old.map(|range| range.keys),
                &self.base,
                complement,
                total,
                &key,
            ),
        };
        let unchanged =
            same_range_selection(&old_rows, old_outside, &range.rows, range.outside(), || {
                !self.base.contains(&key(anchor_row))
            });
        self.range = Some(range);
        !unchanged
    }
}

impl KeyRange {
    /// Builds the keys of `rows` from scratch. Given the base's count of
    /// current rows, lists the rows outside instead when that is shorter.
    /// `reuse` donates its allocation.
    fn build(
        rows: Range<usize>,
        reuse: Option<KeySet>,
        base: &KeySet,
        complement: Option<usize>,
        total: usize,
        key: &impl Fn(usize) -> SelectionKey,
    ) -> Self {
        let mut keys = reuse.unwrap_or_default();
        keys.clear();
        let mut overlap = 0;
        let outside = total.saturating_sub(rows.len());
        match complement {
            Some(base_len) if rows.len() > outside => {
                keys.fill();
                let mut outside_in_base = 0;
                for row in (0..rows.start).chain(rows.end..total) {
                    let key = key(row);
                    outside_in_base += usize::from(base.contains(&key));
                    keys.keys.insert(key);
                }
                overlap = base_len - outside_in_base;
            }
            _ => {
                for row in rows.clone() {
                    let key = key(row);
                    overlap += usize::from(base.contains(&key));
                    keys.keys.insert(key);
                }
            }
        }
        Self {
            rows,
            keys,
            overlap,
        }
    }

    /// The rows of the range not in the base.
    fn outside(&self) -> usize {
        self.rows.len().saturating_sub(self.overlap)
    }
}

/// `a` minus `b`, as up to two ranges.
fn difference(a: &Range<usize>, b: &Range<usize>) -> impl Iterator<Item = Range<usize>> {
    let left = a.start..a.end.min(b.start);
    let right = a.start.max(b.end)..a.end;
    [left, right].into_iter().filter(|range| !range.is_empty())
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::BTreeSet};

    use super::*;

    struct Rows {
        ids: Vec<u64>,
        key_calls: Cell<usize>,
    }

    impl Rows {
        fn new(count: usize) -> Self {
            Self {
                ids: (0..count as u64).map(|ix| ix * 10).collect(),
                key_calls: Cell::new(0),
            }
        }
    }

    impl SelectionSource for Rows {
        fn row_count(&self) -> usize {
            self.ids.len()
        }

        fn row_key(&self, row: usize) -> Option<SelectionKey> {
            self.key_calls.set(self.key_calls.get() + 1);
            Some(self.ids[row].into())
        }
    }

    fn models() -> [SelectionModel; 2] {
        [
            SelectionModel::new().multiple(true),
            SelectionModel::new().multiple(true).keyed(true),
        ]
    }

    fn state(
        model: &mut SelectionModel,
        rows: &Rows,
    ) -> (Vec<usize>, Option<usize>, Option<usize>) {
        let selected = model.selected_rows(rows);
        assert_eq!(model.selected_count(rows), selected.len());
        (selected, model.anchor_row(rows), model.lead_row(rows))
    }

    #[test]
    fn test_interaction_rules() {
        let rows = Rows::new(20);
        for mut model in models() {
            // Click.
            assert!(model.select_only(3, &rows));
            assert_eq!(state(&mut model, &rows), (vec![3], Some(3), Some(3)));
            // Secondary-click toggles in, then out; the lead stays on it.
            assert!(model.toggle(5, &rows));
            assert_eq!(state(&mut model, &rows), (vec![3, 5], Some(5), Some(5)));
            assert!(model.toggle(5, &rows));
            assert_eq!(state(&mut model, &rows), (vec![3], Some(5), Some(5)));
            // Shift-click replaces with anchor..=row.
            assert!(model.extend_to(8, false, &rows));
            assert_eq!(
                state(&mut model, &rows),
                (vec![5, 6, 7, 8], Some(5), Some(8))
            );
            // Secondary+Shift-click adds anchor..=row.
            model.toggle(11, &rows);
            assert!(model.extend_to(13, true, &rows));
            assert_eq!(
                state(&mut model, &rows),
                (vec![5, 6, 7, 8, 11, 12, 13], Some(11), Some(13))
            );
            // Arrow selects only the next row; Shift+arrow extends from it.
            model.select_only(14, &rows);
            model.extend_to(15, false, &rows);
            model.extend_to(16, false, &rows);
            assert_eq!(
                state(&mut model, &rows),
                (vec![14, 15, 16], Some(14), Some(16))
            );
            // Secondary+A keeps the anchor and lead.
            assert!(model.select_all(&rows));
            assert_eq!(
                state(&mut model, &rows),
                ((0..20).collect(), Some(14), Some(16))
            );
            // Escape empties the selection; Shift still extends from the anchor.
            assert!(model.clear(&rows));
            assert_eq!(state(&mut model, &rows), (vec![], Some(14), Some(16)));
            assert!(model.extend_to(12, false, &rows));
            assert_eq!(
                state(&mut model, &rows),
                (vec![12, 13, 14], Some(14), Some(12))
            );
        }
    }

    #[test]
    fn test_single_mode_collapses_to_select_only() {
        let rows = Rows::new(10);
        for mut model in [SelectionModel::new(), SelectionModel::new().keyed(true)] {
            model.select_only(2, &rows);
            assert!(model.toggle(4, &rows));
            assert_eq!(state(&mut model, &rows), (vec![4], Some(4), Some(4)));
            assert!(model.extend_to(7, true, &rows));
            assert_eq!(state(&mut model, &rows), (vec![7], Some(7), Some(7)));
            assert!(!model.select_all(&rows));
            assert!(model.is_row_selected(7, || unreachable!()));
        }
    }

    #[test]
    fn test_unchanged_operations_report_false() {
        let rows = Rows::new(10);
        for mut model in models() {
            assert!(!model.clear(&rows));
            assert!(model.select_only(0, &rows));
            assert!(!model.select_only(0, &rows), "repeated click");
            assert!(
                !model.extend_to(0, false, &rows),
                "Shift+Up on the first row"
            );
            assert!(model.extend_to(4, false, &rows));
            assert!(!model.extend_to(4, false, &rows));
            assert!(!model.extend_to(4, true, &rows));
            assert!(model.select_all(&rows));
            assert!(!model.select_all(&rows));
            assert!(model.select_rows([2, 3], &rows));
            assert!(!model.select_rows([2, 3], &rows));
            // A toggled row moved into the base; Shift onto itself keeps it.
            model.clear(&rows);
            assert!(model.toggle(6, &rows));
            assert!(!model.extend_to(6, false, &rows));
        }
    }

    #[test]
    fn test_select_all_then_toggle_stores_exclusions() {
        let rows = Rows::new(1_000);
        for mut model in models() {
            model.select_all(&rows);
            model.toggle(10, &rows);
            assert_eq!(model.selected_count(&rows), 999);
            assert!(!model.is_row_selected(10, || Some(100u64.into())));
            assert!(model.is_row_selected(11, || Some(110u64.into())));
            match &model.storage {
                Storage::Indexes(selection) => {
                    assert!(selection.base.all);
                    assert_eq!(selection.base.rows.ranges(), &[10..11]);
                }
                Storage::Keys(selection) => {
                    assert!(selection.base.all);
                    assert_eq!(selection.base.keys.len(), 1);
                }
                Storage::Single { .. } => unreachable!(),
            }
        }
    }

    #[test]
    fn test_rows_added_after_select_all_are_selected() {
        for keyed in [false, true] {
            let mut rows = Rows::new(4);
            let mut model = SelectionModel::new().multiple(true).keyed(keyed);
            model.select_all(&rows);
            model.toggle(1, &rows);
            rows.ids.extend([40, 50]);
            model.invalidate_rows(rows.ids.len());
            assert_eq!(state(&mut model, &rows).0, vec![0, 2, 3, 4, 5]);

            // A replaced selection no longer grows, even a range over most rows.
            model.select_only(0, &rows);
            model.extend_to(4, false, &rows);
            rows.ids.push(60);
            model.invalidate_rows(rows.ids.len());
            assert_eq!(state(&mut model, &rows).0, vec![0, 1, 2, 3, 4]);
        }
    }

    #[test]
    fn test_shift_range_is_incremental() {
        let rows = Rows::new(100);
        for mut model in models() {
            model.select_only(50, &rows);
            for (lead, expected) in [
                (55, (50..=55).collect::<Vec<_>>()),
                (52, (50..=52).collect()),
                (45, (45..=50).collect()),
                (50, vec![50]),
            ] {
                model.extend_to(lead, false, &rows);
                assert_eq!(state(&mut model, &rows), (expected, Some(50), Some(lead)));
            }

            // One Shift+arrow step reads one key.
            rows.key_calls.set(0);
            model.extend_to(51, false, &rows);
            assert!(rows.key_calls.get() <= 2);
        }

        // After selecting all, a range over most rows stores the rows outside.
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_all(&rows);
        model.toggle(10, &rows);
        rows.key_calls.set(0);
        model.extend_to(99, true, &rows);
        assert!(rows.key_calls.get() <= 12);
        let Storage::Keys(selection) = &model.storage else {
            unreachable!()
        };
        let range = selection.range.as_ref().unwrap();
        assert!(range.keys.all);
        assert_eq!(range.keys.keys.len(), 10);
        assert_eq!(state(&mut model, &rows).0, (0..100).collect::<Vec<_>>());
        model.extend_to(12, false, &rows);
        assert_eq!(state(&mut model, &rows).0, vec![10, 11, 12]);
    }

    #[test]
    fn test_switching_storage_keeps_selection() {
        let rows = Rows::new(10);
        let mut model = SelectionModel::new();
        model.select_only(4, &rows);
        assert!(!model.set_multiple(true));
        model.toggle(6, &rows);
        assert_eq!(state(&mut model, &rows), (vec![4, 6], Some(6), Some(6)));

        assert!(!model.set_keyed(true, &rows));
        assert!(model.contains(&40u64.into()) && model.contains(&60u64.into()));
        model.select_all(&rows);
        model.toggle(1, &rows);
        assert!(!model.set_keyed(false, &rows));
        assert!(model.contains(&0usize.into()) && !model.contains(&1usize.into()));
        assert_eq!(model.selected_count(&rows), 9);

        model.select_only(3, &rows);
        model.toggle(5, &rows);
        model.toggle(5, &rows);
        assert!(model.set_multiple(false), "the lead was not selected");
        assert!(model.is_empty(&rows));
        model.extend_to(8, false, &rows);
        assert_eq!(state(&mut model, &rows), (vec![8], Some(8), Some(8)));
    }

    #[test]
    fn test_keys_follow_items_after_data_changes() {
        let mut rows = Rows::new(10);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_only(1, &rows);
        model.extend_to(2, false, &rows);
        model.toggle(5, &rows);
        model.extend_to(6, true, &rows);

        rows.ids.reverse();
        assert!(
            model.invalidate_rows(rows.ids.len()),
            "the selected rows moved"
        );
        rows.key_calls.set(0);
        assert_eq!(model.lead_row(&rows), Some(3));
        assert_eq!(rows.key_calls.get(), 5, "the scan stops at the lead");
        assert_eq!(model.anchor_row(&rows), Some(4));
        assert_eq!(state(&mut model, &rows).0, vec![3, 4, 7, 8]);

        // Removing the lead item.
        rows.ids.remove(3);
        model.invalidate_rows(rows.ids.len());
        assert_eq!(state(&mut model, &rows), (vec![3, 6, 7], Some(3), None));

        // Without keys the selection stays at its rows and is cut to the count.
        let mut model = SelectionModel::new().multiple(true);
        model.select_rows([2, 8], &rows);
        assert!(model.invalidate_rows(5));
        assert_eq!(model.selected_rows(&Rows::new(5)), vec![2]);
        assert_eq!(model.lead(), None);
    }

    /// Rows of `ids`, for a data change that keeps some keys and drops
    /// others.
    fn with_ids(ids: impl IntoIterator<Item = u64>) -> Rows {
        Rows {
            ids: ids.into_iter().collect(),
            key_calls: Cell::new(0),
        }
    }

    #[test]
    fn test_shift_range_after_select_all_ignores_removed_keys() {
        let mut rows = Rows::new(10);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_all(&rows);
        model.toggle(0, &rows);
        model.toggle(1, &rows);
        // The first excluded item is removed; its key stays listed.
        rows.ids.remove(0);
        model.invalidate_rows(rows.ids.len());
        assert_eq!(state(&mut model, &rows).0, (1..9).collect::<Vec<_>>());
        // Secondary+Shift up from the last row, one row at a time, shrinks
        // the range down to the anchor without underflowing its overlap.
        model.extend_to(8, true, &rows);
        for row in (0..8).rev() {
            model.extend_to(row, true, &rows);
            assert_eq!(state(&mut model, &rows).0, (0..9).collect::<Vec<_>>());
        }
        // The anchor is the first excluded item, now at row 0.
        assert_eq!(model.anchor_row(&rows), Some(0));
    }

    #[test]
    fn test_select_all_reports_rows_hidden_selection_left_unselected() {
        let rows = Rows::new(6);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_rows([0, 1, 2], &rows);
        // A filter leaves only the three other items.
        let filtered = with_ids([30, 40, 50]);
        model.invalidate_rows(filtered.ids.len());
        assert_eq!(state(&mut model, &filtered).0, Vec::<usize>::new());
        assert!(model.select_all(&filtered));
        assert_eq!(state(&mut model, &filtered).0, vec![0, 1, 2]);
        assert!(!model.select_all(&filtered));
    }

    #[test]
    fn test_count_covers_only_current_rows() {
        // Select all except three, then filter those three out.
        let rows = Rows::new(10);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_all(&rows);
        for row in [7, 8, 9] {
            model.toggle(row, &rows);
        }
        let filtered = with_ids([0, 10, 20, 30]);
        model.invalidate_rows(filtered.ids.len());
        assert_eq!(state(&mut model, &filtered).0, vec![0, 1, 2, 3]);
        // Clearing the filter brings the excluded items back unselected.
        model.invalidate_rows(rows.ids.len());
        assert_eq!(state(&mut model, &rows).0, (0..7).collect::<Vec<_>>());

        // Delete the five selected items.
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_rows(0..5, &rows);
        let remaining = with_ids((5..10).map(|ix| ix * 10));
        model.invalidate_rows(remaining.ids.len());
        assert!(model.is_empty(&remaining));
        assert_eq!(state(&mut model, &remaining).0, Vec::<usize>::new());
        // Hidden items show their selection again when they come back.
        model.invalidate_rows(rows.ids.len());
        assert_eq!(state(&mut model, &rows).0, (0..5).collect::<Vec<_>>());
    }

    #[test]
    fn test_shift_range_over_most_rows_keeps_hidden_exclusions() {
        let rows = Rows::new(10);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_all(&rows);
        model.toggle(9, &rows);
        let filtered = with_ids((0..9).map(|ix| ix * 10));
        model.invalidate_rows(filtered.ids.len());
        model.toggle(0, &filtered);
        // A range over every row would list the rows outside it, and so
        // take in the hidden item too.
        model.extend_to(8, true, &filtered);
        assert_eq!(state(&mut model, &filtered).0, (0..9).collect::<Vec<_>>());
        model.invalidate_rows(rows.ids.len());
        assert_eq!(state(&mut model, &rows).0, (0..9).collect::<Vec<_>>());
    }

    #[test]
    fn test_keyed_rows_reordered_in_place_keep_their_items() {
        let mut rows = Rows::new(10);
        let mut model = SelectionModel::new().multiple(true).keyed(true);
        model.select_only(2, &rows);
        model.extend_to(5, false, &rows);
        // Reordered without `invalidate_rows`, the Shift range still holds
        // its items rather than its rows.
        rows.ids.reverse();
        assert_eq!(state(&mut model, &rows).0, vec![4, 5, 6, 7]);
        assert!(!model.is_row_selected(2, || Some(70u64.into())));
    }

    #[test]
    fn test_reset_forgets_anchor_and_lead() {
        let rows = Rows::new(10);
        for mut model in models() {
            model.select_only(5, &rows);
            assert!(model.reset(&rows));
            assert_eq!(state(&mut model, &rows), (vec![], None, None));
            assert!(!model.reset(&rows));
            // Shift starts over from the clicked row.
            model.extend_to(2, false, &rows);
            assert_eq!(state(&mut model, &rows), (vec![2], Some(2), Some(2)));
        }
    }

    #[test]
    fn test_rows_out_of_range_are_never_selected() {
        let rows = Rows::new(10);
        for mut model in models() {
            model.select_all(&rows);
            assert!(!model.is_row_selected(999, || Some(SelectionKey::from(999usize))));
            assert!(model.select_rows([3, 999], &rows));
            assert_eq!(state(&mut model, &rows), (vec![3], Some(3), Some(3)));
            assert!(!model.select_rows([3, 50], &rows));
        }
    }

    /// Replays random operations, including added, removed and filtered
    /// rows, against a naive model, and checks every reported change both
    /// ways. Keys of rows filtered out stay selected or excluded, and show
    /// so again once the filter is cleared.
    #[test]
    fn test_matches_reference_model() {
        /// Ids, or with `all` every id except those listed.
        #[derive(Clone, Default)]
        struct Members {
            all: bool,
            ids: BTreeSet<u64>,
        }

        impl Members {
            fn contains(&self, id: u64) -> bool {
                self.ids.contains(&id) != self.all
            }

            fn set(&mut self, id: u64, selected: bool) {
                if selected != self.all {
                    self.ids.insert(id);
                } else {
                    self.ids.remove(&id);
                }
            }
        }

        /// The selection is `base` plus the rows anchor..=lead.
        #[derive(Clone, Default)]
        struct Reference {
            base: Members,
            range: Option<(usize, usize)>,
            anchor: Option<u64>,
            lead: Option<u64>,
        }

        impl Reference {
            fn is_selected(&self, row: usize, ids: &[u64]) -> bool {
                self.base.contains(ids[row])
                    || self
                        .range
                        .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&row))
            }

            fn commit(&mut self, ids: &[u64]) {
                if let Some((a, b)) = self.range.take() {
                    for &id in &ids[a.min(b)..=a.max(b)] {
                        self.base.set(id, true);
                    }
                }
            }

            fn visible(&self, ids: &[u64]) -> (Vec<usize>, Option<usize>, Option<usize>) {
                let position =
                    |id: Option<u64>| id.and_then(|id| ids.iter().position(|&x| x == id));
                (
                    (0..ids.len())
                        .filter(|&row| self.is_selected(row, ids))
                        .collect(),
                    position(self.anchor),
                    position(self.lead),
                )
            }
        }

        for keyed in [false, true] {
            for seed in 1..=6u64 {
                let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                let mut next = |bound: usize| {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    (rng % bound.max(1) as u64) as usize
                };
                // Without keys an item is its row, so ids stay 0..len.
                let mut rows = Rows::new(16);
                rows.ids = (0..16).collect();
                let mut next_id = 1_000;
                // The items before a filter, restored when it is cleared.
                let mut filtered_out: Option<Vec<u64>> = None;
                let mut model = SelectionModel::new().multiple(true).keyed(keyed);
                let mut reference = Reference::default();

                for step in 0..4_000 {
                    let len = rows.ids.len();
                    if len == 0 {
                        rows.ids.push(if keyed { next_id } else { 0 });
                        next_id += 1;
                        model.invalidate_rows(1);
                        continue;
                    }
                    let before = reference.visible(&rows.ids);
                    let row = next(len);
                    let id = rows.ids[row];
                    let changed = match next(13) {
                        0..=1 => {
                            reference.base = Members::default();
                            reference.base.set(id, true);
                            reference.range = None;
                            reference.anchor = Some(id);
                            reference.lead = Some(id);
                            model.select_only(row, &rows)
                        }
                        2..=3 => {
                            reference.commit(&rows.ids);
                            let selected = reference.base.contains(id);
                            reference.base.set(id, !selected);
                            reference.anchor = Some(id);
                            reference.lead = Some(id);
                            model.toggle(row, &rows)
                        }
                        4..=8 => {
                            let additive = next(3) == 0;
                            let anchor_row = match reference.anchor {
                                Some(anchor) => rows.ids.iter().position(|&x| x == anchor).unwrap(),
                                None => {
                                    reference.anchor = Some(id);
                                    row
                                }
                            };
                            if !additive {
                                reference.base = Members::default();
                            }
                            reference.range = Some((anchor_row, row));
                            reference.lead = Some(id);
                            model.extend_to(row, additive, &rows)
                        }
                        9 => {
                            reference.base = Members {
                                all: true,
                                ids: BTreeSet::new(),
                            };
                            reference.range = None;
                            model.select_all(&rows)
                        }
                        10 => {
                            reference.base = Members::default();
                            reference.range = None;
                            model.clear(&rows)
                        }
                        _ => {
                            reference.commit(&rows.ids);
                            let selected_before = before.0;
                            let added = next(3);
                            let removed = next(3).min(len);
                            if !keyed {
                                rows.ids.truncate(len - removed);
                                let start = rows.ids.len() as u64;
                                rows.ids.extend(start..start + added as u64);
                            } else if next(4) == 0 {
                                // A filter: a part of the items, and some
                                // that were not there, until it is cleared.
                                let full = filtered_out.get_or_insert_with(|| rows.ids.clone());
                                let mut ids: Vec<u64> =
                                    full.iter().copied().filter(|_| next(2) == 0).collect();
                                for _ in 0..added {
                                    ids.insert(next(ids.len() + 1), next_id);
                                    next_id += 1;
                                }
                                rows.ids = ids;
                            } else if let Some(full) = filtered_out.take().filter(|_| next(2) == 0)
                            {
                                rows.ids = full;
                            } else {
                                for ix in (1..len).rev() {
                                    rows.ids.swap(ix, next(ix + 1));
                                }
                                for _ in 0..removed {
                                    rows.ids.remove(next(rows.ids.len()));
                                }
                                for _ in 0..added {
                                    rows.ids.insert(next(rows.ids.len() + 1), next_id);
                                    next_id += 1;
                                }
                            }
                            let ids = &rows.ids;
                            for id in [&mut reference.anchor, &mut reference.lead] {
                                *id = id.filter(|id| ids.contains(id));
                            }
                            if !keyed {
                                reference.base.ids.retain(|&id| (id as usize) < ids.len());
                            }
                            // Keys of hidden items stay in the reference too.
                            let changed = model.invalidate_rows(ids.len());
                            let after = reference.visible(&rows.ids);
                            assert!(
                                changed || selected_before == after.0,
                                "seed {seed}, keyed {keyed}, step {step}: missed change"
                            );
                            assert_eq!(
                                state(&mut model, &rows),
                                after,
                                "seed {seed}, keyed {keyed}, step {step}"
                            );
                            continue;
                        }
                    };

                    let after = reference.visible(&rows.ids);
                    assert_eq!(
                        changed,
                        before != after,
                        "seed {seed}, keyed {keyed}, step {step}: reported change"
                    );
                    assert_eq!(
                        state(&mut model, &rows),
                        after,
                        "seed {seed}, keyed {keyed}, step {step}"
                    );
                }
            }
        }
    }
}
