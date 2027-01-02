use std::ops::Range;

use gpui::{
    Along, App, Axis, Bounds, Context, ElementId, EventEmitter, FocusHandle, IsZero, Pixels,
    Window, px,
};

mod panel;
mod resize_handle;
pub use panel::*;
pub use resize_handle::{
    HandleEdge, ResizeHandle, ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState,
    resize_handle,
};

#[doc(hidden)]
pub const PANEL_MIN_SIZE: Pixels = px(100.);

/// Create a [`ResizablePanelGroup`] with horizontal resizing
pub fn h_resizable(id: impl Into<ElementId>) -> ResizablePanelGroup {
    ResizablePanelGroup::new(id).axis(Axis::Horizontal)
}

/// Create a [`ResizablePanelGroup`] with vertical resizing
pub fn v_resizable(id: impl Into<ElementId>) -> ResizablePanelGroup {
    ResizablePanelGroup::new(id).axis(Axis::Vertical)
}

/// Create a [`ResizablePanel`].
pub fn resizable_panel() -> ResizablePanel {
    ResizablePanel::new()
}

/// State for a [`ResizablePanel`]
#[derive(Debug, Clone)]
pub struct ResizableState {
    /// The `axis` will sync to actual axis of the ResizablePanelGroup in use.
    axis: Axis,
    panels: Vec<ResizablePanelState>,
    sizes: Vec<Pixels>,
    resizing_panel_ix: Option<usize>,
    bounds: Bounds<Pixels>,
}

impl Default for ResizableState {
    fn default() -> Self {
        Self {
            axis: Axis::Horizontal,
            panels: vec![],
            sizes: vec![],
            resizing_panel_ix: None,
            bounds: Bounds::default(),
        }
    }
}

impl ResizableState {
    /// Get the size of the panels.
    pub fn sizes(&self) -> &Vec<Pixels> {
        &self.sizes
    }

    /// The panel sizes to write out when the layout is saved.
    ///
    /// While a panel is hidden its siblings stretch over its space, and
    /// [`Self::sizes`] reports the stretched sizes. Saved, those come back as
    /// the preferred sizes on the next load and leave the hidden panel no
    /// room once it is shown again. So while any panel is hidden every panel
    /// reports its preferred size, which is the split it had before, moved by
    /// any drag since.
    pub(crate) fn layout_sizes(&self) -> Vec<Pixels> {
        if !self.panels.iter().any(|panel| panel.hidden) {
            return self.sizes.clone();
        }
        self.panels
            .iter()
            .zip(&self.sizes)
            .map(|(panel, size)| panel.size.unwrap_or(*size))
            .collect()
    }

    /// Whether a resize handle is being dragged.
    ///
    /// Starting a drag does not notify, so read this while rendering during
    /// the drag rather than relying on a notification when it starts.
    pub fn is_resizing(&self) -> bool {
        self.resizing_panel_ix.is_some()
    }

    /// Programmatically resize the panel at `ix` to `size`, redistributing
    /// space among siblings using the same logic as a drag.
    ///
    /// The size change respects the visible panels' `size_range` and available space.
    /// Emits `ResizablePanelEvent::Resized` so subscribers (e.g. preference
    /// persistence) see the change just as if the user had dragged a handle.
    ///
    /// Hidden panels and out-of-range indices are ignored. The last visible
    /// panel resizes using the boundary with its previous visible sibling.
    pub fn resize_panel(
        &mut self,
        ix: usize,
        size: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panels.get(ix).is_none_or(|panel| panel.hidden) {
            return;
        }
        if self.next_visible_panel(ix).is_some() {
            self.resize_panel_at_handle(ix, size, window, cx);
        } else if let Some(previous) = self.previous_visible_panel(ix) {
            // Last panel: drive its size by resizing the previous sibling so
            // the freed space lands here.
            let delta = self.panels[ix].bounds.size.along(self.axis) - size;
            let previous_size = self.panels[previous].bounds.size.along(self.axis);
            self.resize_panel_at_handle(previous, previous_size + delta, window, cx);
        }
        self.done_resizing(cx);
    }

    /// Insert a panel state at `ix`, or append it when no index is supplied.
    ///
    /// Existing panel sizes are redistributed so their total remains equal to
    /// the current container size.
    pub fn insert_panel(
        &mut self,
        size: Option<Pixels>,
        ix: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let panel_state = ResizablePanelState {
            size,
            ..Default::default()
        };

        let size = size.unwrap_or(PANEL_MIN_SIZE);

        // We make sure that the size always sums up to the container size
        // by reducing the size of all other panels first.
        let container_size = self.container_size().max(px(1.));
        let total_leftover_size = (container_size - size).max(px(1.));

        for (i, panel) in self.panels.iter_mut().enumerate() {
            if panel.hidden {
                continue;
            }
            let ratio = self.sizes[i] / container_size;
            self.sizes[i] = total_leftover_size * ratio;
            panel.size = Some(self.sizes[i]);
        }

        if let Some(ix) = ix {
            self.panels.insert(ix, panel_state);
            self.sizes.insert(ix, size);
        } else {
            self.panels.push(panel_state);
            self.sizes.push(size);
        };

        cx.notify();
    }

    /// Adopt slot sizes decided by an owner that keeps its own record of the
    /// layout — the dock's pane tree does.
    ///
    /// Unlike [`Self::insert_panel`], nothing is redistributed: the caller has
    /// already decided how the space divides, and re-normalizing here would
    /// undo exactly that decision. Slots the caller left unconstrained keep
    /// whatever they had.
    pub(crate) fn adopt_sizes(&mut self, sizes: &[Option<Pixels>], cx: &mut Context<Self>) {
        let mut changed = false;
        for (ix, size) in sizes.iter().enumerate() {
            // The preference is mirrored exactly, `None` included. That is the
            // load-bearing half: `insert_panel` resolves every existing
            // panel's `None` into a concrete value as a side effect of
            // redistributing, so after inserting one slot the caller's "these
            // two are equally unconstrained" has quietly become "that one is
            // pinned, this one is the only flexible slot" — and the flexible
            // one then swallows whatever the pinned ones leave over.
            if let Some(panel) = self.panels.get_mut(ix) {
                if panel.size != *size {
                    panel.size = *size;
                    changed = true;
                }
                if panel.hidden {
                    continue;
                }
            }

            // The measurement only moves when the tree names a size; an
            // unconstrained slot keeps whatever it was last laid out at until
            // the next pass recomputes it.
            let Some(size) = size else { continue };
            if let Some(slot) = self.sizes.get_mut(ix) {
                if *slot != *size {
                    *slot = *size;
                    changed = true;
                }
            }
        }

        if changed {
            cx.notify();
        }
    }

    pub(crate) fn sync_panels_count(
        &mut self,
        axis: Axis,
        panels_count: usize,
        cx: &mut Context<Self>,
    ) {
        let mut changed = self.axis != axis;
        self.axis = axis;

        if panels_count > self.panels.len() {
            let diff = panels_count - self.panels.len();
            self.panels
                .extend(vec![ResizablePanelState::default(); diff]);
            self.sizes.extend(vec![PANEL_MIN_SIZE; diff]);
            changed = true;
        }

        if panels_count < self.panels.len() {
            self.panels.truncate(panels_count);
            self.sizes.truncate(panels_count);
            // The divider being dragged may have gone with its panel.
            self.resizing_panel_ix = self.resizing_panel_ix.filter(|ix| *ix < panels_count);
            changed = true;
        }

        if changed {
            // We need to make sure the total size is in line with the container size.
            self.adjust_to_container_size(cx);
        }
    }

    /// Give each panel about to show for the first time the size it declares.
    ///
    /// A panel hidden since it joined the group was never laid out and has no
    /// preferred size, only the placeholder in `sizes`. It is held as a fixed
    /// one until its first measure, which records whether it is, so that its
    /// siblings make room for it, as they do for a panel shown from the start.
    fn adopt_initial_sizes(&mut self, panels: &[ResizablePanel]) {
        for (state, panel) in self.panels.iter_mut().zip(panels) {
            if !state.hidden || !panel.visible || state.size.is_some() {
                continue;
            }
            let Some(size) = panel.initial_size.filter(|size| !size.is_zero()) else {
                continue;
            };
            state.size = Some(size.min(panel.size_range.end).max(panel.size_range.start));
            state.fixed = true;
        }
    }

    fn sync_panel_visibility(
        &mut self,
        visibility: impl Iterator<Item = bool>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut revealed = false;
        for ((panel, size), visible) in self.panels.iter_mut().zip(&mut self.sizes).zip(visibility)
        {
            if panel.hidden == visible {
                panel.hidden = !visible;
                // Hidden panels keep their slot and preferred size but occupy no space.
                *size = if visible {
                    panel.size.unwrap_or(PANEL_MIN_SIZE)
                } else {
                    px(0.)
                };
                revealed |= visible;
                changed = true;
            }
        }
        if revealed {
            // While a panel was hidden its siblings filled its space, and a
            // container resize in the meantime may have stretched their
            // measured sizes. Bring every shown panel back to its preferred
            // size so the revealed one finds its share again instead of being
            // pushed out of view.
            for (panel, size) in self.panels.iter().zip(&mut self.sizes) {
                if let (false, Some(preferred)) = (panel.hidden, panel.size) {
                    *size = preferred;
                }
            }
            self.shrink_to_container();
        }
        if changed {
            self.resizing_panel_ix = None;
            // A drag's layout was for the panels that were hidden then.
            for panel in &mut self.panels {
                panel.dragged = None;
            }
            // Flex lays out the visible panels without replacing their preferred sizes.
            cx.notify();
        }
    }

    /// Scale the shown panels that are not fixed down until the group fits
    /// its container.
    ///
    /// Preferred sizes can add up to more than the container: a layout saved
    /// while a panel was hidden may have recorded its siblings' stretched
    /// sizes as their preference. Restoring them as they are pushes the
    /// revealed panel out of view, so they keep their proportions instead.
    fn shrink_to_container(&mut self) {
        let container = self.container_size();
        if container <= px(0.) {
            return;
        }
        let sum = |fixed: bool| {
            self.panels
                .iter()
                .zip(&self.sizes)
                .filter(|(panel, _)| !panel.hidden && panel.fixed == fixed)
                .map(|(_, size)| size.as_f32())
                .sum::<f32>()
        };
        let (fixed_size, flexible) = (px(sum(true)), sum(false));
        let available = container - fixed_size;
        if !flexible.is_finite() || flexible <= 0. || available <= px(0.) {
            return;
        }
        let flexible_size = px(flexible);
        if flexible_size <= available {
            return;
        }

        // What the siblings of a panel shown for the first time preferred was
        // measured without it, so they keep the size that makes room for it,
        // also while another panel is still hidden.
        let first_shown = self.panels.iter().any(|panel| {
            !panel.hidden && panel.fixed && panel.bounds.size.along(self.axis).is_zero()
        });
        let record_preference = first_shown || !self.panels.iter().any(|panel| panel.hidden);
        for (panel, size) in self.panels.iter_mut().zip(&mut self.sizes) {
            if panel.hidden || panel.fixed {
                continue;
            }
            *size = available * (*size / flexible_size);
            if record_preference {
                panel.size = Some(*size);
            }
        }
    }

    fn previous_visible_panel(&self, ix: usize) -> Option<usize> {
        (0..ix).rfind(|&ix| !self.panels[ix].hidden)
    }

    fn next_visible_panel(&self, ix: usize) -> Option<usize> {
        (ix + 1..self.panels.len()).find(|&ix| !self.panels[ix].hidden)
    }

    /// Whether [`Self::update_panel_size`] with these arguments would change
    /// anything. A panel reports its bounds as it prepaints, every frame it
    /// is drawn; updating the state for the same bounds would mark it, and
    /// every view that reads it, changed on every frame.
    pub(crate) fn panel_size_changes(
        &self,
        panel_ix: usize,
        bounds: Bounds<Pixels>,
        size_range: &Range<Pixels>,
        fixed: bool,
    ) -> bool {
        let Some(panel) = self.panels.get(panel_ix) else {
            return true;
        };
        // `PANEL_MIN_SIZE` is the placeholder of a panel that has not been
        // laid out yet, but it is also a size a panel can legitimately have.
        // Only the former is a first measure to adopt: once the panel has
        // bounds, the same ones change nothing and must not mark the state
        // changed again on every frame.
        let first_measure = self.sizes.get(panel_ix).map(|size| size.as_f32())
            == Some(PANEL_MIN_SIZE.as_f32())
            && panel.bounds.size.along(self.axis).is_zero();
        first_measure
            || panel.bounds != bounds
            || panel.size_range != *size_range
            || panel.fixed != fixed
            // A panel alone in taking up the slack keeps its bounds when its
            // preferred size moves, and the next drag reads what it moves the
            // panel against the preferred size of the last measure.
            || panel.measured_preference != panel.size
    }

    pub(crate) fn update_panel_size(
        &mut self,
        panel_ix: usize,
        bounds: Bounds<Pixels>,
        size_range: Range<Pixels>,
        fixed: bool,
        cx: &mut Context<Self>,
    ) {
        self.panels[panel_ix].fixed = fixed;
        let size = bounds.size.along(self.axis);
        // The first measure gives a freshly created panel its size. It is
        // recognized by the placeholder in `sizes` and the absence of bounds:
        // `PANEL_MIN_SIZE` alone cannot tell it from a panel measured at the
        // minimum, whose preference must not be rewritten by its bounds.
        if self.sizes[panel_ix].as_f32() == PANEL_MIN_SIZE.as_f32()
            && self.panels[panel_ix].bounds.size.along(self.axis).is_zero()
        {
            self.sizes[panel_ix] = size;
            self.panels[panel_ix].size = Some(size);
        }
        self.panels[panel_ix].measured_preference = self.panels[panel_ix].size;
        self.panels[panel_ix].bounds = bounds;
        self.panels[panel_ix].size_range = size_range;
        cx.notify();
    }

    /// Remove the panel at `panel_ix` and redistribute the remaining space.
    pub fn remove_panel(&mut self, panel_ix: usize, cx: &mut Context<Self>) {
        self.panels.remove(panel_ix);
        self.sizes.remove(panel_ix);
        if let Some(resizing_panel_ix) = self.resizing_panel_ix {
            if resizing_panel_ix > panel_ix {
                self.resizing_panel_ix = Some(resizing_panel_ix - 1);
            }
        }
        self.adjust_to_container_size(cx);
    }

    /// Reset the panel at `panel_ix` while preserving its current size.
    pub fn reset_panel(&mut self, panel_ix: usize, cx: &mut Context<Self>) {
        let panel = &mut self.panels[panel_ix];
        *panel = ResizablePanelState {
            hidden: panel.hidden,
            size: if panel.hidden { panel.size } else { None },
            handle_focus: std::mem::take(&mut panel.handle_focus),
            ..Default::default()
        };
        self.adjust_to_container_size(cx);
    }

    /// Remove all panel state.
    pub fn clear(&mut self) {
        self.panels.clear();
        self.sizes.clear();
        self.resizing_panel_ix = None;
    }

    #[inline]
    /// Return the measured size of the group along its resize axis.
    pub fn container_size(&self) -> Pixels {
        self.bounds.size.along(self.axis)
    }

    pub(crate) fn done_resizing(&mut self, cx: &mut Context<Self>) {
        self.resizing_panel_ix = None;
        cx.emit(ResizablePanelEvent::Resized);
    }

    /// Resize the panel at `ix` by treating `ix` as the drag-handle position
    /// between it and the next visible panel.
    ///
    /// This is the worker behind drag interactions and the public
    /// [`Self::resize_panel`] API.
    fn resize_panel_at_handle(
        &mut self,
        ix: usize,
        size: Pixels,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panels.get(ix).is_none_or(|panel| panel.hidden) {
            return;
        }
        let Some(next) = self.next_visible_panel(ix) else {
            return;
        };
        // The pointer position is relative to the last layout, not the flex basis.
        let mut sizes: Vec<_> = self
            .panels
            .iter()
            .map(|panel| {
                if panel.hidden {
                    px(0.)
                } else {
                    panel.bounds.size.along(self.axis)
                }
            })
            .collect();
        let delta = size - sizes[ix];
        if delta > px(0.) {
            self.transfer_size(&mut sizes, ix, next..self.panels.len(), delta);
        } else if delta < px(0.) {
            self.transfer_size(&mut sizes, next, (0..=ix).rev(), -delta);
        }

        if sizes != self.sizes {
            // With a panel hidden, the shown panels stand in for its space, and
            // as in `adjust_to_container_size` their stretched size is not a
            // preference. Each one is laid out at its new size, and its
            // preference moves by what the drag moved it, so the hidden panel
            // finds its room again when it returns. What it moved is read
            // against the last layout and the preference that layout had,
            // which two moves before the next paint share. A drag into the
            // hidden panel's room stops the preference at the panel's minimum,
            // and leaves the hidden panel less room.
            let stand_in = self.panels.iter().any(|panel| panel.hidden);
            for (panel, &size) in self.panels.iter_mut().zip(&sizes) {
                if panel.hidden {
                    continue;
                }
                match (stand_in, panel.measured_preference) {
                    (true, Some(measured)) => {
                        let moved = size - panel.bounds.size.along(self.axis);
                        let preferred = (measured + moved).max(panel.size_range.start);
                        panel.size = Some(preferred);
                        panel.dragged = Some((preferred, size));
                    }
                    _ => panel.size = Some(size),
                }
            }
            self.sizes = sizes;
            cx.notify();
        }
    }

    /// Move the handle after the panel at `ix` by `delta`, by the rules of a
    /// drag, and report the resize if it moved anything.
    ///
    /// This is a whole gesture, as a key press is. While a drag is on it does
    /// nothing, so it cannot end the drag.
    pub(crate) fn move_handle(
        &mut self,
        ix: usize,
        delta: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_resizing() {
            return false;
        }
        let Some(panel) = self.panels.get(ix) else {
            return false;
        };
        let size = panel.bounds.size.along(self.axis) + delta;
        self.resize_panel_at_handle(ix, size, window, cx);

        // Layout rounds a panel to whole device pixels, so one at its limit can
        // be off it by a part of one. That is no room to move.
        let device_pixel = px(0.99 / window.scale_factor());
        let moved = self.panels.iter().zip(&self.sizes).any(|(panel, size)| {
            !panel.hidden && (*size - panel.bounds.size.along(self.axis)).abs() > device_pixel
        });
        if moved {
            self.done_resizing(cx);
        }
        moved
    }

    /// Where the handle after the panel at `ix` is, measured from the start of
    /// the group, and the range the panels' limits let it move in.
    pub(crate) fn handle_position(&self, ix: usize) -> (Pixels, Range<Pixels>) {
        let size = |ix: usize| self.shown_size(ix);
        let current = (0..=ix).fold(px(0.), |position, ix| position + size(ix));
        let Some(next) = self.next_visible_panel(ix) else {
            return (current, current..current);
        };

        // What the panels on one side can give, as far as the first one on the
        // other side can take it. The same rules as `transfer_size`.
        let room = |receiver: usize, donors: &mut dyn Iterator<Item = usize>| {
            donors
                .enumerate()
                .filter(|(index, ix)| {
                    let panel = &self.panels[*ix];
                    !panel.hidden && (!panel.fixed || *index == 0)
                })
                .fold(px(0.), |room, (_, ix)| {
                    room + (size(ix) - self.panels[ix].size_range.start).max(px(0.))
                })
                .min((self.panels[receiver].size_range.end - size(receiver)).max(px(0.)))
        };
        let start = current - room(next, &mut (0..=ix).rev());
        let end = current + room(ix, &mut (next..self.panels.len()));
        (current, start..end)
    }

    /// The size the panel at `ix` had in the last layout. That is what a drag
    /// and a key move it from; `sizes` can be past a limit that held it back.
    fn shown_size(&self, ix: usize) -> Pixels {
        let panel = &self.panels[ix];
        if panel.hidden {
            px(0.)
        } else {
            panel.bounds.size.along(self.axis)
        }
    }

    /// Whether the handle after the panel at `ix` has room to move in either
    /// direction. Asked for every handle on every frame, so unlike
    /// [`Self::handle_position`] it copies no sizes.
    pub(crate) fn can_move_handle(&self, ix: usize) -> bool {
        let Some(next) = self.next_visible_panel(ix) else {
            return false;
        };
        // A panel that just joined has no layout to answer from until this frame
        // is drawn. Most can move, and the next frame knows.
        if self.shown_size(ix).is_zero() || self.shown_size(next).is_zero() {
            return true;
        }
        let can_grow = |ix: usize| self.shown_size(ix) < self.panels[ix].size_range.end;
        let can_shrink = |(index, ix): (usize, usize)| {
            let panel = &self.panels[ix];
            !panel.hidden
                && (!panel.fixed || index == 0)
                && self.shown_size(ix) > panel.size_range.start
        };
        (can_grow(ix) && (next..self.panels.len()).enumerate().any(can_shrink))
            || (can_grow(next) && (0..=ix).rev().enumerate().any(can_shrink))
    }

    /// The focus of the handle after the panel at `ix`, once it has one.
    pub(crate) fn handle_focus(&self, ix: usize) -> Option<FocusHandle> {
        self.panels[ix].handle_focus.0.clone()
    }

    pub(crate) fn create_handle_focus(&mut self, ix: usize, cx: &mut App) -> FocusHandle {
        let focus = cx.focus_handle();
        self.panels[ix].handle_focus.0 = Some(focus.clone());
        focus
    }

    fn transfer_size(
        &self,
        sizes: &mut [Pixels],
        receiver: usize,
        donors: impl Iterator<Item = usize>,
        delta: Pixels,
    ) {
        let capacity = (self.panels[receiver].size_range.end - sizes[receiver]).max(px(0.));
        let mut remaining = delta.min(capacity);
        for (index, donor) in donors.enumerate() {
            if remaining.is_zero() {
                break;
            }
            let panel = &self.panels[donor];
            // A fixed panel can shrink only if it borders the dragged handle.
            if panel.hidden || (panel.fixed && index != 0) {
                continue;
            }
            let amount = remaining.min((sizes[donor] - panel.size_range.start).max(px(0.)));
            sizes[donor] -= amount;
            sizes[receiver] += amount;
            remaining -= amount;
        }
    }

    /// Adjust panel sizes according to the container size.
    ///
    /// When the container size changes, the panels should take up the same percentage as they did before.
    fn adjust_to_container_size(&mut self, cx: &mut Context<Self>) {
        if self.container_size().is_zero() {
            return;
        }

        // A panel with no size preference is laid out by flex, and its entry
        // in `sizes` is a placeholder until something measures it. Rescaling
        // by a ratio computed from that placeholder drags the panels that
        // *do* have a preference along with it: a 200px sidebar beside one
        // flexible panel comes back 587px wide on the frame after the first,
        // which reads as the layout jumping once for no reason. Flex already
        // fits the container, so there is nothing here to adjust.
        if self
            .panels
            .iter()
            .any(|panel| !panel.hidden && panel.size.is_none())
        {
            return;
        }

        // Fixed panels keep their size; the other panels share what is left
        // in the same proportions as before. A container too small for the
        // fixed panels leaves every size alone, so the proportions survive
        // until it grows again.
        let sum = |fixed: bool| {
            self.panels
                .iter()
                .zip(&self.sizes)
                .filter(|(panel, _)| !panel.hidden && panel.fixed == fixed)
                .map(|(_, size)| size.as_f32())
                .sum::<f32>()
        };
        let (fixed_size, total) = (px(sum(true)), sum(false));
        if !total.is_finite() || total <= 0. {
            return;
        }
        let total_size = px(total);
        let available = self.container_size() - fixed_size;
        if available <= px(0.) {
            return;
        }

        // With a panel hidden, the shown panels only stand in for its space
        // until it returns. Their stretched size is not a preference, and
        // recording it as one would leave no room for the hidden panel later.
        let record_preference = !self.panels.iter().any(|panel| panel.hidden);
        for i in 0..self.panels.len() {
            if self.panels[i].hidden {
                continue;
            }
            if self.panels[i].fixed {
                if record_preference {
                    self.panels[i].size = Some(self.sizes[i]);
                }
                continue;
            }
            let size = self.sizes[i];
            let ratio = size / total_size;
            let new_size = available * ratio;

            self.sizes[i] = new_size;
            if record_preference {
                self.panels[i].size = Some(new_size);
            }
        }
        cx.notify();
    }
}

impl EventEmitter<ResizablePanelEvent> for ResizableState {}

#[derive(Debug, Clone, Default)]
pub(crate) struct ResizablePanelState {
    pub size: Option<Pixels>,
    pub size_range: Range<Pixels>,
    bounds: Bounds<Pixels>,
    /// The preferred size the panel had when `bounds` were measured.
    measured_preference: Option<Pixels>,
    /// While a sibling is hidden, the preferred size a drag recorded and the
    /// size it gave the panel, stretch included. The panel is laid out at that
    /// size for as long as its preferred size is the one recorded.
    dragged: Option<(Pixels, Pixels)>,
    /// See [`ResizablePanel::fixed`].
    pub(crate) fixed: bool,
    hidden: bool,
    /// The focus of the handle after this panel, once it could move.
    handle_focus: HandleFocus,
}

/// A copy of a state starts without it: two dividers in a window cannot share
/// one focus.
#[derive(Debug, Default)]
struct HandleFocus(Option<FocusHandle>);

impl Clone for HandleFocus {
    fn clone(&self) -> Self {
        Self(None)
    }
}

impl ResizablePanelState {
    /// The size the panel is laid out from: its preferred size, or the size a
    /// drag gave it while a sibling is hidden.
    fn layout_size(&self) -> Option<Pixels> {
        match self.dragged {
            Some((preferred, size)) if self.size == Some(preferred) => Some(size),
            _ => self.size,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use gpui::{
        App, AppContext as _, Axis, Context, InputEvent as _, InteractiveElement as _, IntoElement,
        Modifiers, MouseButton, ParentElement as _, Pixels, Render, Styled as _, TestAppContext,
        VisualTestContext, Window, div, point, prelude::FluentBuilder as _, px, size,
    };

    use super::{
        ResizableState, ResizeHandleContext, ResizeHandleState, h_resizable, resizable_panel,
        v_resizable,
    };

    struct MixedSizingHarness {
        width: Pixels,
    }

    impl Render for MixedSizingHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).h(px(100.)).child(
                h_resizable("mixed-sizing")
                    .child(
                        resizable_panel()
                            .size(px(240.))
                            .child(div().size_full().debug_selector(|| "fixed-sidebar".into())),
                    )
                    .child(
                        resizable_panel().child(
                            div()
                                .size_full()
                                .debug_selector(|| "flexible-content".into()),
                        ),
                    ),
            )
        }
    }

    #[gpui::test]
    fn mixed_sizing_is_stable_between_resize_and_followup_frame(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| MixedSizingHarness { width: px(800.) });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
        let before = cx.debug_bounds("fixed-sidebar").unwrap().size.width;

        view.update(cx, |view, cx| {
            view.width = px(1200.);
            cx.notify();
        });
        cx.run_until_parked();
        let settled_frame = cx.debug_bounds("fixed-sidebar").unwrap().size.width;
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let followup_frame = cx.debug_bounds("fixed-sidebar").unwrap().size.width;

        // Resizable panels preserve their proportional sizing across a
        // container resize; the important invariant is that applying the
        // state on the follow-up frame does not move the divider again.
        assert_ne!(settled_frame, before);
        assert_eq!(followup_frame, settled_frame);
    }

    #[gpui::test]
    fn panels_added_together_join_the_ones_before(cx: &mut TestAppContext) {
        struct Panels;
        impl Render for Panels {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let panel = |name: &'static str| {
                    resizable_panel()
                        .child(div().size_full().debug_selector(move || name.to_string()))
                };
                div().w(px(600.)).h(px(100.)).child(
                    h_resizable("panels")
                        .child(panel("sidebar"))
                        .children(["content", "details"].map(panel)),
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Panels);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for name in ["sidebar", "content", "details"] {
            assert!(
                cx.debug_bounds(name).is_some(),
                "{name} is not in the group"
            );
        }
    }

    struct FixedPanelHarness {
        width: Pixels,
        fixed: bool,
        state: gpui::Entity<ResizableState>,
    }

    impl Render for FixedPanelHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).h(px(100.)).child(
                h_resizable("fixed-panel")
                    .with_state(&self.state)
                    .child(
                        resizable_panel()
                            .size(px(240.))
                            .size_range(px(100.)..px(480.))
                            .when(self.fixed, |panel| panel.fixed())
                            .child(div().size_full().debug_selector(|| "fp-sidebar".into())),
                    )
                    .child(
                        resizable_panel()
                            .size(px(400.))
                            .child(div().size_full().debug_selector(|| "fp-main".into())),
                    )
                    .child(
                        resizable_panel()
                            .child(div().size_full().debug_selector(|| "fp-aside".into())),
                    ),
            )
        }
    }

    /// A fixed panel keeps its size when the container resizes, the other
    /// panels share the rest in their proportions, and a container briefly
    /// too small for the fixed panel does not lose those proportions. A drag
    /// on another handle does not take space from it either.
    #[gpui::test]
    fn fixed_panel_keeps_its_size_across_a_container_resize(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (view, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| FixedPanelHarness {
                width: px(840.),
                fixed: true,
                state,
            }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
        let widths = |cx: &mut VisualTestContext| {
            ["fp-sidebar", "fp-main", "fp-aside"].map(|selector| {
                cx.debug_bounds(selector)
                    .expect("every panel must lay out")
                    .size
                    .width
            })
        };
        assert_eq!(widths(cx), [px(240.), px(400.), px(200.)]);

        for (width, expected) in [
            (px(1140.), Some([px(240.), px(600.), px(300.)])),
            (px(200.), None),
            (px(600.), Some([px(240.), px(240.), px(120.)])),
        ] {
            view.update(cx, |view, cx| {
                view.width = width;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(widths(cx)[0], px(240.), "{width:?}");
            if let Some(expected) = expected {
                assert_eq!(widths(cx), expected, "{width:?}");
            }
        }

        // Dragging the main panel below its minimum takes the rest from the
        // panel after it, not from the fixed sidebar before it.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.resize_panel(1, px(50.), window, cx));
            window.draw(cx).clear(cx);
        });
        assert_eq!(widths(cx), [px(240.), px(100.), px(260.)]);

        // Its own handle still resizes the fixed sidebar, and it keeps the
        // new width when the container resizes again.
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.resize_panel(0, px(300.), window, cx));
            window.draw(cx).clear(cx);
        });
        assert_eq!(widths(cx), [px(300.), px(100.), px(200.)]);
        view.update(cx, |view, cx| {
            view.width = px(900.);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(widths(cx)[0], px(300.));
    }

    /// A panel made fixed after its first frame, while its bounds stay the
    /// same, keeps its size on the next container resize.
    #[gpui::test]
    fn panel_made_fixed_in_place_keeps_its_size_across_a_container_resize(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (view, cx) = cx.add_window_view(move |_, _| FixedPanelHarness {
            width: px(840.),
            fixed: false,
            state,
        });
        let draw = |cx: &mut VisualTestContext, update: fn(&mut FixedPanelHarness)| {
            view.update(cx, |view, cx| {
                update(view);
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        draw(cx, |_| {});
        draw(cx, |view| view.fixed = true);
        draw(cx, |view| view.width = px(1140.));

        let sidebar = cx
            .debug_bounds("fp-sidebar")
            .expect("the sidebar must lay out");
        assert_eq!(sidebar.size.width, px(240.));
    }

    struct CallerStateHarness {
        width: Pixels,
        state: gpui::Entity<ResizableState>,
    }

    impl Render for CallerStateHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).h(px(100.)).child(
                h_resizable("caller-state")
                    .with_state(&self.state)
                    .child(
                        resizable_panel()
                            .size(px(240.))
                            .child(div().size_full().debug_selector(|| "cs-sidebar".into())),
                    )
                    .child(resizable_panel().child(div().size_full())),
            )
        }
    }

    /// A group whose state the caller owns (`with_state`, as the dock does)
    /// has no `use_keyed_state` observer behind it, so the settling frame has
    /// to be scheduled by the deferred notify rather than by that observer.
    #[gpui::test]
    fn caller_owned_state_settles_on_the_same_frame(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (view, cx) = cx.add_window_view(move |_, _| CallerStateHarness {
            width: px(800.),
            state,
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        view.update(cx, |view, cx| {
            view.width = px(1200.);
            cx.notify();
        });
        cx.run_until_parked();
        let settled = cx.debug_bounds("cs-sidebar").unwrap().size.width;
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let followup = cx.debug_bounds("cs-sidebar").unwrap().size.width;

        assert_eq!(followup, settled, "settling frame must not be pending");
    }

    struct ResizableHarness {
        state: gpui::Entity<ResizableState>,
        resizes: Rc<Cell<usize>>,
    }

    impl Render for ResizableHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).h(px(100.)).child(
                h_resizable("resizable")
                    .with_state(&self.state)
                    .on_resize({
                        let resizes = self.resizes.clone();
                        move |_, _, _| resizes.set(resizes.get() + 1)
                    })
                    .child(
                        resizable_panel()
                            .size(px(150.))
                            .child(div().size_full().debug_selector(|| "first-panel".into())),
                    )
                    .child(
                        resizable_panel()
                            .size(px(250.))
                            .child(div().size_full().debug_selector(|| "second-panel".into())),
                    ),
            )
        }
    }

    fn harness(
        cx: &mut TestAppContext,
    ) -> (
        &mut VisualTestContext,
        gpui::Entity<ResizableState>,
        Rc<Cell<usize>>,
    ) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let resizes = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            let resizes = resizes.clone();
            move |_, _| ResizableHarness { state, resizes }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, state, resizes)
    }

    /// A view reading a [`ResizableState`], counting its renders.
    #[cfg(feature = "gpui-fast")]
    struct StateReader {
        state: gpui::Entity<ResizableState>,
        renders: Rc<Cell<usize>>,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for StateReader {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let _ = self.state.read(cx).sizes.len();
            div()
        }
    }

    /// Panels beside a [`StateReader`] of their state.
    #[cfg(feature = "gpui-fast")]
    struct ReaderBesidePanels {
        state: gpui::Entity<ResizableState>,
        reader: gpui::Entity<StateReader>,
    }

    #[cfg(feature = "gpui-fast")]
    impl Render for ReaderBesidePanels {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(800.))
                .h(px(100.))
                .child(self.reader.clone())
                .child(
                    h_resizable("reader-panels")
                        .with_state(&self.state)
                        .child(resizable_panel().size(px(240.)).child(div().size_full()))
                        .child(resizable_panel().child(div().size_full())),
                )
        }
    }

    /// Drawing panels again at the bounds they had changes nothing in their
    /// state: a view reading it, beside them in a view drawn again, is not
    /// built again for it.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn redrawing_panels_where_they_were_leaves_their_readers_retained(cx: &mut TestAppContext) {
        let renders = Rc::new(Cell::new(0));
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (view, cx) = cx.add_window_view({
            let state = state.clone();
            let renders = renders.clone();
            move |_, cx| ReaderBesidePanels {
                state: state.clone(),
                reader: cx.new(|_| StateReader { state, renders }),
            }
        });
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        let before = renders.get();
        for _ in 0..3 {
            view.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        assert_eq!(renders.get(), before, "the reader rendered again");
    }

    /// A panel laid out at exactly the minimum panel size has been
    /// measured: the minimum is also the placeholder of a panel that has
    /// never been laid out, so the two used to be indistinguishable. The
    /// panel then looked fresh on every frame: its bounds were re-adopted
    /// as its preference and the state was marked changed each time,
    /// rebuilding every view that read it.
    #[gpui::test]
    fn a_panel_measured_at_the_minimum_reports_no_change_for_the_same_bounds(
        cx: &mut TestAppContext,
    ) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.bounds.size = size(px(100.), px(100.));
                state.sync_panels_count(Axis::Horizontal, 1, cx);
                let bounds = gpui::Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(100.), px(100.)),
                };
                let size_range = px(100.)..Pixels::MAX;

                // The first measure is adopted: the placeholder is not a size.
                assert!(state.panel_size_changes(0, bounds, &size_range, false));
                state.update_panel_size(0, bounds, size_range.clone(), false, cx);
                assert_eq!(state.panels[0].size, Some(px(100.)));

                // The same bounds on the next frame change nothing, also
                // though the panel is exactly at the minimum.
                assert!(
                    !state.panel_size_changes(0, bounds, &size_range, false),
                    "a measured panel at the minimum reported a change again"
                );
            });
        });
    }

    #[gpui::test]
    fn dynamic_panel_lifecycle_is_owned_by_resizable_state(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.bounds.size = size(px(400.), px(100.));
                state.panels.push(Default::default());
                state.sizes.push(px(400.));
                state.insert_panel(Some(px(200.)), None, cx);
                assert_eq!(state.sizes(), &vec![px(200.), px(200.)]);

                state.reset_panel(0, cx);
                assert_eq!(state.sizes(), &vec![px(200.), px(200.)]);

                state.remove_panel(0, cx);
                assert_eq!(state.sizes(), &vec![px(400.)]);

                state.clear();
                assert!(state.sizes().is_empty());
            });
        });
    }

    #[gpui::test]
    fn group_measures_panels_and_programmatic_resize_uses_drag_rules(cx: &mut TestAppContext) {
        let (cx, state, _) = harness(cx);
        let first = cx.debug_bounds("first-panel").unwrap();
        let second = cx.debug_bounds("second-panel").unwrap();
        assert_eq!(first.size.width + second.size.width, px(400.));

        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.resize_panel(0, px(220.), window, cx);
            });
            window.draw(cx).clear(cx);
        });

        state.read_with(cx, |state, _| {
            assert_eq!(state.sizes(), &vec![px(220.), px(180.)]);
        });
    }

    #[gpui::test]
    fn resizing_uses_measured_sizes_and_respects_both_limits(cx: &mut TestAppContext) {
        let (cx, state, _) = harness(cx);
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                let first = state.panels[0].bounds.size.width;
                let second = state.panels[1].bounds.size.width;
                state.sizes[0] = first - px(20.);
                state.panels[0].size_range.start = first - px(30.);
                state.panels[1].size_range.end = second + px(10.);
                state.resize_panel_at_handle(0, first - px(50.), window, cx);
                assert_eq!(state.sizes.as_slice(), &[first - px(10.), second + px(10.)]);

                state.panels[1].size_range.end = second + px(60.);
                state.resize_panel_at_handle(0, first - px(50.), window, cx);
                assert_eq!(state.sizes.as_slice(), &[first - px(30.), second + px(30.)]);
            });
        });
    }

    #[gpui::test]
    fn hiding_a_panel_preserves_its_slot_and_preferred_size(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                // Wide enough for the panel inserted below, so revealing the
                // hidden one does not have to shrink anything to fit.
                state.bounds.size = size(px(700.), px(100.));
                state.sync_panels_count(Axis::Horizontal, 3, cx);
                state.adopt_sizes(&[Some(px(200.)); 3], cx);

                state.sync_panel_visibility([true, false, true].into_iter(), cx);
                assert_eq!(state.sizes.as_slice(), &[px(200.), px(0.), px(200.)]);
                assert_eq!(state.next_visible_panel(0), Some(2));
                assert_eq!(state.previous_visible_panel(2), Some(0));

                state.insert_panel(Some(px(100.)), None, cx);
                state.sync_panel_visibility([true; 4].into_iter(), cx);
                assert_eq!(state.sizes[1], px(200.));
                assert_eq!(state.next_visible_panel(0), Some(1));
            });
        });
    }

    #[gpui::test]
    fn revealing_a_panel_restores_the_split_after_the_container_was_measured(
        cx: &mut TestAppContext,
    ) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.sync_panels_count(Axis::Vertical, 2, cx);
                state.adopt_sizes(&[Some(px(405.)), Some(px(405.))], cx);

                // The second panel starts hidden, so the first one fills the
                // container when it is measured for the first time.
                state.sync_panel_visibility([true, false].into_iter(), cx);
                state.bounds.size = size(px(300.), px(810.));
                state.adjust_to_container_size(cx);
                assert_eq!(state.sizes.as_slice(), &[px(810.), px(0.)]);
                assert_eq!(state.panels[0].size, Some(px(405.)));

                // Revealing it brings back the split it was given, instead of
                // leaving it no room next to the stretched first panel.
                state.sync_panel_visibility([true, true].into_iter(), cx);
                assert_eq!(state.sizes.as_slice(), &[px(405.), px(405.)]);
            });
        });
    }

    #[gpui::test]
    fn saving_while_a_panel_is_hidden_writes_the_split_it_will_return_to(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.sync_panels_count(Axis::Vertical, 2, cx);
                state.adopt_sizes(&[Some(px(405.)), Some(px(405.))], cx);
                state.sync_panel_visibility([true, false].into_iter(), cx);
                state.bounds.size = size(px(300.), px(810.));
                state.adjust_to_container_size(cx);
                assert_eq!(state.sizes.as_slice(), &[px(810.), px(0.)]);

                // The stretched first panel is not what a reload should restore.
                assert_eq!(state.layout_sizes(), vec![px(405.), px(405.)]);

                state.sync_panel_visibility([true, true].into_iter(), cx);
                assert_eq!(state.layout_sizes(), vec![px(405.), px(405.)]);
            });
        });
    }

    #[gpui::test]
    fn revealing_a_panel_fits_a_split_saved_from_stretched_sizes(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                // A layout saved while the second panel was hidden recorded the
                // first one at the full height of the container.
                state.sync_panels_count(Axis::Vertical, 2, cx);
                state.adopt_sizes(&[Some(px(810.)), Some(px(405.))], cx);
                state.sync_panel_visibility([true, false].into_iter(), cx);
                state.bounds.size = size(px(300.), px(810.));
                state.adjust_to_container_size(cx);

                // Revealing the second panel keeps the saved proportions but
                // fits them into the container, so it is not pushed out of view.
                state.sync_panel_visibility([true, true].into_iter(), cx);
                assert_eq!(state.sizes.as_slice(), &[px(540.), px(270.)]);
                assert_eq!(state.layout_sizes(), vec![px(540.), px(270.)]);
            });
        });
    }

    /// Three panels whose middle one can be hidden, at 200, 300 and 400px
    /// while all of them show. Over a hidden middle's space the first one
    /// grows with the last, up to the last's maximum, or, fixed, leaves all of
    /// it to the last.
    struct HiddenMiddleHarness {
        state: gpui::Entity<ResizableState>,
        first_fixed: bool,
        last_max: Pixels,
        middle_visible: bool,
    }

    impl Render for HiddenMiddleHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(900.)).h(px(100.)).child(
                h_resizable("hidden-middle")
                    .with_state(&self.state)
                    .child(
                        resizable_panel()
                            .size(px(200.))
                            .when(self.first_fixed, |panel| panel.fixed())
                            .child(div().size_full().debug_selector(|| "hm-first".into())),
                    )
                    .child(
                        resizable_panel()
                            .size(px(300.))
                            .visible(self.middle_visible)
                            .child(div().size_full().debug_selector(|| "hm-middle".into())),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(100.)..self.last_max)
                            .child(div().size_full().debug_selector(|| "hm-last".into())),
                    ),
            )
        }
    }

    fn hidden_middle(
        cx: &mut TestAppContext,
        first_fixed: bool,
        last_max: Pixels,
    ) -> (
        &mut VisualTestContext,
        gpui::Entity<HiddenMiddleHarness>,
        gpui::Entity<ResizableState>,
    ) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (view, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| HiddenMiddleHarness {
                state,
                first_fixed,
                last_max,
                middle_visible: true,
            }
        });
        redraw(cx);
        redraw(cx);
        (cx, view, state)
    }

    fn redraw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn show_middle(
        view: &gpui::Entity<HiddenMiddleHarness>,
        visible: bool,
        cx: &mut VisualTestContext,
    ) {
        view.update(cx, |view, cx| {
            view.middle_visible = visible;
            cx.notify();
        });
        redraw(cx);
        redraw(cx);
    }

    fn widths<const N: usize>(
        cx: &mut VisualTestContext,
        selectors: [&'static str; N],
    ) -> [Pixels; N] {
        selectors.map(|selector| {
            cx.debug_bounds(selector)
                .expect("every shown panel must lay out")
                .size
                .width
        })
    }

    /// Press the handle at `edge`, move the pointer through `to` with no
    /// paint in between, and let go.
    fn drag_edge(cx: &mut VisualTestContext, edge: Pixels, to: &[Pixels]) {
        let at = |x: Pixels| point(x, px(50.));
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::MouseDownEvent {
                    position: at(edge - px(2.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            for &x in to {
                window.dispatch_event(
                    gpui::MouseMoveEvent {
                        position: at(x),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            window.dispatch_event(
                gpui::MouseUpEvent {
                    position: at(to.last().copied().unwrap_or(edge)),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        });
        redraw(cx);
    }

    /// While a panel is hidden, the panels beside it stand in for its space.
    /// A drag between them moves their preferred sizes by what it moved them,
    /// not to their stretched sizes, so the hidden panel comes back at its
    /// width, and they at theirs moved by the drags.
    #[gpui::test]
    fn dragging_while_a_panel_is_hidden_leaves_it_its_width(cx: &mut TestAppContext) {
        // The first and the last panel with the middle hidden, after the first
        // grows by 50px, then shrinks by 100px.
        for (first_fixed, grown, shrunk) in [
            (false, [px(400.), px(500.)], [px(300.), px(600.)]),
            (true, [px(250.), px(650.)], [px(150.), px(750.)]),
        ] {
            let (cx, view, _) = hidden_middle(cx, first_fixed, Pixels::MAX);
            show_middle(&view, false, cx);

            // Two moves before the next paint, then a drag after it.
            let edge = cx.debug_bounds("hm-last").unwrap().left();
            drag_edge(cx, edge, &[edge + px(20.), edge + px(50.)]);
            assert_eq!(
                widths(cx, ["hm-first", "hm-last"]),
                grown,
                "fixed: {first_fixed}"
            );
            drag_edge(cx, grown[0], &[grown[0] - px(100.)]);
            assert_eq!(
                widths(cx, ["hm-first", "hm-last"]),
                shrunk,
                "fixed: {first_fixed}"
            );

            show_middle(&view, true, cx);
            assert_eq!(
                widths(cx, ["hm-first", "hm-middle", "hm-last"]),
                [px(150.), px(300.), px(450.)],
                "fixed: {first_fixed}"
            );
        }
    }

    /// A drag while a panel is hidden lays the panels out where it put them,
    /// also where a limit holds one, and flex over the hidden panel's space
    /// would not put them there from their preferred sizes.
    #[gpui::test]
    fn dragging_while_a_panel_is_hidden_follows_the_pointer_at_a_limit(cx: &mut TestAppContext) {
        // Down to its minimum, the last panel gives the first more than its
        // own stretch over the hidden middle's space. Its preference stops at
        // its minimum, and leaves the middle less room.
        {
            let (cx, view, state) = hidden_middle(cx, false, Pixels::MAX);
            show_middle(&view, false, cx);
            let edge = cx.debug_bounds("hm-last").unwrap().left();
            drag_edge(cx, edge, &[px(700.)]);
            assert_eq!(widths(cx, ["hm-first", "hm-last"]), [px(700.), px(200.)]);
            state.read_with(cx, |state, _| {
                assert_eq!(state.layout_sizes(), vec![px(550.), px(300.), px(100.)]);
            });
        }

        // At its maximum, the last panel leaves the rest of the middle's
        // space to the first.
        let (cx, view, _) = hidden_middle(cx, false, px(500.));
        show_middle(&view, false, cx);
        let edge = cx.debug_bounds("hm-last").unwrap().left();
        drag_edge(cx, edge, &[edge + px(20.)]);
        assert_eq!(widths(cx, ["hm-first", "hm-last"]), [px(420.), px(480.)]);
        show_middle(&view, true, cx);
        assert_eq!(
            widths(cx, ["hm-first", "hm-middle", "hm-last"]),
            [px(220.), px(300.), px(380.)]
        );

        // Hidden again, the panels stretch from their preferred sizes, not
        // from where the drag laid them out.
        show_middle(&view, false, cx);
        assert_eq!(widths(cx, ["hm-first", "hm-last"]), [px(400.), px(500.)]);
    }

    /// A panel alone in standing in for a hidden one fills the same space
    /// whatever its preferred size, so a new preference, as the dock adopts
    /// one, leaves its bounds where they were. A drag after it moves the new
    /// preference, and a split adopted after the drag is laid out as adopted.
    #[gpui::test]
    fn dragging_while_a_panel_is_hidden_moves_the_preference_last_adopted(cx: &mut TestAppContext) {
        let (cx, view, state) = hidden_middle(cx, true, Pixels::MAX);
        show_middle(&view, false, cx);
        let adopt = |cx: &mut VisualTestContext| {
            state.update(cx, |state, cx| {
                state.adopt_sizes(&[Some(px(200.)), Some(px(300.)), Some(px(350.))], cx);
            });
            redraw(cx);
        };
        adopt(cx);

        let edge = cx.debug_bounds("hm-last").unwrap().left();
        drag_edge(cx, edge, &[edge + px(50.)]);
        state.read_with(cx, |state, _| {
            assert_eq!(state.layout_sizes(), vec![px(250.), px(300.), px(300.)]);
        });

        adopt(cx);
        assert_eq!(widths(cx, ["hm-first", "hm-last"]), [px(200.), px(700.)]);
    }

    /// A page between two side panels, 200px and 448px wide, hidden at first.
    struct HiddenSidesHarness {
        state: gpui::Entity<ResizableState>,
        fixed: bool,
        shown: [bool; 2],
    }

    impl Render for HiddenSidesHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let side = |ix: usize, size: Pixels, name: &'static str| {
                resizable_panel()
                    .size(size)
                    .visible(self.shown[ix])
                    .when(self.fixed, |panel| panel.fixed())
                    .child(div().size_full().debug_selector(move || name.into()))
            };
            div().w(px(1158.)).h(px(100.)).child(
                h_resizable("hidden-sides")
                    .with_state(&self.state)
                    .child(side(0, px(200.), "hs-left"))
                    .child(
                        resizable_panel()
                            .child(div().size_full().debug_selector(|| "hs-page".into())),
                    )
                    .child(side(1, px(448.), "hs-right")),
            )
        }
    }

    /// A panel hidden since the group's first draw shows at the size it
    /// declares, as one shown from the start does, before or after the panel
    /// that filled its space, together with another one or while that one is
    /// still hidden. From then on it keeps the width a drag gives it.
    #[gpui::test]
    fn a_panel_hidden_at_first_shows_at_its_declared_size(cx: &mut TestAppContext) {
        for fixed in [true, false] {
            for (shown, expected) in [
                ([true, true], [px(200.), px(510.), px(448.)]),
                ([true, false], [px(200.), px(958.), px(0.)]),
                ([false, true], [px(0.), px(710.), px(448.)]),
            ] {
                let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
                let (view, cx) = cx.add_window_view({
                    let state = state.clone();
                    move |_, _| HiddenSidesHarness {
                        state,
                        fixed,
                        shown: [false, false],
                    }
                });
                let show = |cx: &mut VisualTestContext, shown| {
                    view.update(cx, |view, cx| {
                        view.shown = shown;
                        cx.notify();
                    });
                    redraw(cx);
                    redraw(cx);
                };
                let drawn = |cx: &mut VisualTestContext| {
                    ["hs-left", "hs-page", "hs-right"].map(|selector| {
                        cx.debug_bounds(selector)
                            .map_or(px(0.), |bounds| bounds.size.width)
                    })
                };
                redraw(cx);
                redraw(cx);
                assert_eq!(drawn(cx), [px(0.), px(1158.), px(0.)]);

                show(cx, shown);
                assert_eq!(drawn(cx), expected, "fixed: {fixed}, shown: {shown:?}");
                state.read_with(cx, |state, _| {
                    assert_eq!(state.sizes(), &expected, "fixed: {fixed}, shown: {shown:?}");
                });

                if shown == [true, true] {
                    cx.update(|window, cx| {
                        state.update(cx, |state, cx| state.resize_panel(2, px(500.), window, cx));
                    });
                    show(cx, [true, false]);
                    show(cx, [true, true]);
                    assert_eq!(drawn(cx), [px(200.), px(458.), px(500.)], "fixed: {fixed}");
                }
            }
        }
    }

    #[gpui::test]
    fn dragging_the_handle_resizes_and_emits_once(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        assert!(!state.read_with(cx, |state, _| state.is_resizing()));

        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(boundary + px(10.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(220.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        assert!(state.read_with(cx, |state, _| state.is_resizing()));
        cx.simulate_mouse_up(
            point(px(220.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );

        state.read_with(cx, |state, _| {
            assert_eq!(state.sizes(), &vec![px(220.), px(180.)]);
            assert!(!state.is_resizing());
        });
        assert_eq!(resizes.get(), 1);
    }

    /// Press `key` and give the sizes after it, and how often `on_resize` ran.
    fn press(
        cx: &mut VisualTestContext,
        state: &gpui::Entity<ResizableState>,
        resizes: &Cell<usize>,
        key: &str,
    ) -> (Vec<Pixels>, usize) {
        resizes.set(0);
        cx.simulate_keystrokes(key);
        redraw(cx);
        let sizes = state.read_with(cx, |state, _| state.sizes().clone());
        (sizes, resizes.get())
    }

    #[gpui::test]
    fn keys_move_a_focused_handle_and_report_each_move(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        cx.update(|window, cx| window.focus_next(cx));

        for (key, first, reported) in [
            ("right", 160., 1),
            ("left", 150., 1),
            ("left", 140., 1),
            // Not this handle's axis, and shortcuts of the application.
            ("up", 140., 0),
            ("down", 140., 0),
            ("ctrl-right", 140., 0),
            // Both panels keep their minimum of 100px, and a key that cannot
            // move the handle reports nothing.
            ("home", 100., 1),
            ("home", 100., 0),
            ("left", 100., 0),
            ("end", 300., 1),
            ("right", 300., 0),
        ] {
            assert_eq!(
                press(cx, &state, &resizes, key),
                (vec![px(first), px(400. - first)], reported),
                "{key}"
            );
        }
        assert!(!state.read_with(cx, |state, _| state.is_resizing()));
    }

    #[gpui::test]
    fn a_key_during_a_drag_leaves_the_drag_alone(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        cx.update(|window, cx| window.focus_next(cx));
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(220.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );

        assert_eq!(
            press(cx, &state, &resizes, "right"),
            (vec![px(220.), px(180.)], 0)
        );
        assert!(state.read_with(cx, |state, _| state.is_resizing()));
    }

    #[gpui::test]
    fn up_and_down_move_the_handle_of_a_vertical_group(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| VerticalDragHarness { state }
        });
        redraw(cx);
        cx.update(|window, cx| window.focus_next(cx));

        for (key, first) in [("down", 160.), ("up", 150.), ("right", 150.)] {
            let (sizes, _) = press(cx, &state, &Cell::new(0), key);
            assert_eq!(sizes, vec![px(first), px(400. - first)], "{key}");
        }
    }

    /// Panels of 100px each, of which each takes the given range.
    struct RangesHarness {
        state: gpui::Entity<ResizableState>,
        ranges: Vec<std::ops::Range<Pixels>>,
    }

    impl Render for RangesHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(100.) * self.ranges.len() as f32)
                .h(px(100.))
                .child(h_resizable("ranges").with_state(&self.state).children(
                    self.ranges.iter().map(|range| {
                        resizable_panel()
                            .size(px(100.))
                            .size_range(range.clone())
                            .child(div().size_full())
                    }),
                ))
        }
    }

    fn ranges(
        cx: &mut TestAppContext,
        ranges: Vec<std::ops::Range<Pixels>>,
    ) -> (&mut VisualTestContext, gpui::Entity<ResizableState>) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| RangesHarness { state, ranges }
        });
        redraw(cx);
        (cx, state)
    }

    /// Home and End go as far as a drag does: past a panel at its minimum to
    /// the one behind it, and no further than a maximum.
    #[gpui::test]
    fn keys_stop_where_a_drag_stops(cx: &mut TestAppContext) {
        let (cx, state) = ranges(
            cx,
            vec![
                px(40.)..Pixels::MAX,
                px(60.)..px(130.),
                px(50.)..Pixels::MAX,
            ],
        );
        // Each handle is a Tab stop, in the order of the panels.
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
        });

        let none = Cell::new(0);
        let (sizes, _) = press(cx, &state, &none, "end");
        assert_eq!(sizes, vec![px(100.), px(130.), px(70.)]);
        let (sizes, _) = press(cx, &state, &none, "home");
        assert_eq!(sizes, vec![px(40.), px(60.), px(200.)]);
    }

    struct FieldsHarness {
        dialog: gpui::FocusHandle,
        fields: Vec<gpui::FocusHandle>,
    }

    impl FieldsHarness {
        fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
            Self {
                dialog: cx.focus_handle(),
                fields: (0..4).map(|_| cx.focus_handle().tab_stop(true)).collect(),
            }
        }
    }

    impl Render for FieldsHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let field = |ix: usize| {
                resizable_panel().child(div().id(ix).size_full().track_focus(&self.fields[ix]))
            };
            div()
                .track_focus(&self.dialog)
                .w(px(600.))
                .h(px(400.))
                .child(
                    h_resizable("outer")
                        .child(field(0))
                        .child(
                            resizable_panel()
                                .child(v_resizable("inner").child(field(1)).child(field(2))),
                        )
                        .child(field(3)),
                )
        }
    }

    /// Tab meets a divider before the panel it stands in front of.
    #[gpui::test]
    fn tab_follows_the_order_on_the_screen(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(FieldsHarness::new);
        redraw(cx);
        redraw(cx);
        let fields = view.read_with(cx, |view, _| view.fields.clone());
        let order: Vec<_> = (0..7)
            .map(|_| {
                cx.update(|window, cx| {
                    window.focus_next(cx);
                    let focused = window.focused(cx).unwrap();
                    fields.iter().position(|field| *field == focused)
                })
            })
            .collect();
        assert_eq!(
            order,
            [Some(0), None, Some(1), None, Some(2), None, Some(3)],
            "`None` is a divider"
        );
    }

    /// A focus trap asks whether the focus is still inside it before the next
    /// frame is drawn, and moves on if not.
    #[gpui::test]
    fn a_divider_is_inside_what_contains_its_group(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(FieldsHarness::new);
        redraw(cx);
        redraw(cx);
        let (fields, dialog) =
            view.read_with(cx, |view, _| (view.fields.clone(), view.dialog.clone()));
        cx.update(|window, cx| {
            window.focus(&fields[0], cx);
            window.focus_next(cx);
            assert!(!fields.contains(&window.focused(cx).unwrap()));
            assert!(dialog.contains_focused(window, cx));
        });
    }

    #[gpui::test]
    fn a_handle_beside_a_hidden_panel_reads_what_is_on_the_screen(cx: &mut TestAppContext) {
        let (cx, view, state) = hidden_middle(cx, false, Pixels::MAX);
        view.update(cx, |view, cx| {
            view.middle_visible = false;
            cx.notify();
        });
        redraw(cx);
        redraw(cx);
        let boundary = cx.debug_bounds("hm-last").unwrap().left();
        state.read_with(cx, |state, _| {
            let (position, range) = state.handle_position(0);
            assert_eq!(position, boundary);
            assert_eq!(range, px(100.)..px(800.));
            assert!(state.can_move_handle(0));
        });
    }

    #[gpui::test]
    fn a_handle_that_cannot_move_is_no_tab_stop(cx: &mut TestAppContext) {
        let (cx, _) = ranges(
            cx,
            vec![
                px(100.)..px(100.),
                px(50.)..Pixels::MAX,
                px(50.)..Pixels::MAX,
            ],
        );
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.focus_next(cx);
                window.focused(cx)
            })
        };
        let first = focused(cx);
        assert!(first.is_some(), "the handle that moves is a Tab stop");
        assert_eq!(focused(cx), first, "and it is the only one");
    }

    #[gpui::test]
    fn pressing_a_handle_leaves_the_focus_where_it_is(cx: &mut TestAppContext) {
        let (cx, _, _) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        for button in [MouseButton::Left, MouseButton::Right] {
            let position = point(boundary - px(2.), px(50.));
            cx.simulate_mouse_down(position, button, Modifiers::default());
            cx.simulate_mouse_up(position, button, Modifiers::default());
            assert!(cx.update(|window, cx| window.focused(cx)).is_none());
        }
    }

    #[gpui::test]
    fn a_handle_is_a_splitter_with_its_position_as_value(cx: &mut TestAppContext) {
        let (cx, _, _) = harness(cx);
        cx.simulate_accessibility_activation();
        redraw(cx);
        let value = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                crate::test_support::snapshots(window)
                    .into_iter()
                    .find(|node| node.role() == Some(gpui::Role::Splitter))
                    .and_then(|node| node.numeric_value())
            })
        };
        assert_eq!(value(cx), Some(150.));

        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("right");
        // Only the frames the group asks for, so the value is not left behind.
        cx.run_until_parked();
        assert_eq!(value(cx), Some(160.));
    }

    /// A group that grows gives the room a panel at its maximum leaves to the
    /// others. The splitter reads that layout, and moves from it.
    #[gpui::test]
    fn a_splitter_reads_the_layout_when_a_limit_holds_a_panel(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let width = std::rc::Rc::new(Cell::new(px(300.)));
        let (view, cx) = cx.add_window_view({
            let (state, width) = (state.clone(), width.clone());
            move |_, _| LimitHarness { state, width }
        });
        cx.simulate_accessibility_activation();
        redraw(cx);
        redraw(cx);
        width.set(px(900.));
        view.update(cx, |_, cx| cx.notify());
        // Nothing but what the group itself asks for draws the next frames.
        cx.run_until_parked();

        let boundary = cx.debug_bounds("limit-second").unwrap().left();
        assert_eq!(boundary, px(150.));
        let value = cx.update(|window, _| {
            crate::test_support::snapshots(window)
                .into_iter()
                .find(|node| node.role() == Some(gpui::Role::Splitter))
                .and_then(|node| node.numeric_value())
        });
        assert_eq!(value, Some(150.));
        state.read_with(cx, |state, _| {
            assert_eq!(state.handle_position(0), (px(150.), px(50.)..px(150.)));
        });
    }

    struct LimitHarness {
        state: gpui::Entity<ResizableState>,
        width: std::rc::Rc<Cell<Pixels>>,
    }

    impl Render for LimitHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width.get()).h(px(100.)).child(
                h_resizable("limit")
                    .with_state(&self.state)
                    .child(
                        resizable_panel()
                            .size(px(100.))
                            .size_range(px(50.)..px(150.)),
                    )
                    .child(
                        resizable_panel()
                            .size(px(200.))
                            .size_range(px(50.)..Pixels::MAX)
                            .child(div().size_full().debug_selector(|| "limit-second".into())),
                    ),
            )
        }
    }

    /// A limit between two device pixels is laid out at one of them.
    #[gpui::test]
    fn a_key_at_a_limit_between_device_pixels_reports_nothing(cx: &mut TestAppContext) {
        let (cx, state) = ranges(
            cx,
            vec![
                px(40.3)..Pixels::MAX,
                px(60.)..Pixels::MAX,
                px(50.)..Pixels::MAX,
            ],
        );
        cx.update(|window, cx| window.focus_next(cx));
        let none = Cell::new(0);
        press(cx, &state, &none, "home");
        redraw(cx);
        let resized = std::rc::Rc::new(Cell::new(0));
        let _subscription = cx.update(|_, cx| {
            let resized = resized.clone();
            cx.subscribe(&state, move |_, _: &super::ResizablePanelEvent, _| {
                resized.set(resized.get() + 1)
            })
        });
        press(cx, &state, &none, "home");
        assert_eq!(resized.get(), 0);
        press(cx, &state, &none, "right");
        assert_eq!(resized.get(), 1);
    }

    /// A group of a fixed width with this many panels.
    struct JoinHarness(usize);

    impl Render for JoinHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(600.)).h(px(100.)).child(
                h_resizable("join")
                    .children((0..self.0).map(|_| resizable_panel().child(div().size_full()))),
            )
        }
    }

    #[gpui::test]
    fn a_panel_that_just_joined_has_a_tab_stop(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| JoinHarness(2));
        redraw(cx);
        redraw(cx);
        cx.update(|window, cx| window.focus_next(cx));
        let first = cx.update(|window, cx| window.focused(cx)).unwrap();

        view.update(cx, |view, cx| {
            view.0 = 3;
            cx.notify();
        });
        // The group keeps its width, so one frame is all that is drawn.
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_next(cx));
        let second = cx.update(|window, cx| window.focused(cx)).unwrap();
        assert!(first != second, "Tab skipped the divider of the new panel");
    }

    #[gpui::test]
    fn a_copied_state_has_its_own_divider_focus(cx: &mut TestAppContext) {
        let (cx, state) = ranges(cx, vec![px(40.)..Pixels::MAX, px(60.)..Pixels::MAX]);
        state.read_with(cx, |state, _| {
            assert!(state.handle_focus(0).is_some());
            assert!(state.clone().handle_focus(0).is_none());
        });
    }

    #[gpui::test]
    fn a_handle_position_ranges_over_what_the_panels_allow(cx: &mut TestAppContext) {
        let (cx, state) = ranges(
            cx,
            vec![
                px(40.)..Pixels::MAX,
                px(60.)..px(130.),
                px(50.)..Pixels::MAX,
            ],
        );
        state.read_with(cx, |state, _| {
            assert_eq!(state.handle_position(0), (px(100.), px(70.)..px(190.)));
            assert_eq!(state.handle_position(1), (px(200.), px(100.)..px(230.)));
        });
    }

    #[gpui::test]
    fn dragging_before_the_next_paint_resizes_and_emits_once(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();

        // Dispatch the whole gesture in one update. The simulation helpers
        // allow a paint between events and hide stale listener state.
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::MouseDownEvent {
                    position: point(boundary - px(2.), px(50.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            for x in [boundary + px(10.), px(220.)] {
                window.dispatch_event(
                    gpui::MouseMoveEvent {
                        position: point(x, px(50.)),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            assert_eq!(state.read(cx).resizing_panel_ix, Some(0));
            assert_eq!(state.read(cx).sizes(), &vec![px(220.), px(180.)]);
            assert_eq!(resizes.get(), 0);

            // Repeated release and subsequent movement must not reuse the
            // active index from the gesture that just finished.
            for _ in 0..2 {
                window.dispatch_event(
                    gpui::MouseUpEvent {
                        position: point(px(220.), px(50.)),
                        button: MouseButton::Left,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            window.dispatch_event(
                gpui::MouseMoveEvent {
                    position: point(px(260.), px(50.)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(state.read(cx).resizing_panel_ix, None);
            assert_eq!(state.read(cx).sizes(), &vec![px(220.), px(180.)]);
            assert_eq!(resizes.get(), 1);
        });
    }

    #[gpui::test]
    fn cancelled_drag_does_not_reuse_the_painted_index(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(boundary + px(10.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            assert_eq!(state.read(cx).resizing_panel_ix, Some(0));
            window.draw(cx).clear(cx);
            state.update(cx, |state, cx| state.resize_panel(0, px(210.), window, cx));
            cx.stop_active_drag(window);
            assert_eq!(state.read(cx).resizing_panel_ix, None);

            // Cancel after painting the active index, then deliver queued
            // events without replacing that frame's listeners.
            window.dispatch_event(
                gpui::MouseMoveEvent {
                    position: point(px(260.), px(50.)),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui::MouseUpEvent {
                    position: point(px(260.), px(50.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(state.read(cx).sizes(), &vec![px(210.), px(190.)]);
            assert_eq!(state.read(cx).resizing_panel_ix, None);
            assert_eq!(resizes.get(), 0);
        });
    }

    #[gpui::test]
    fn clearing_mid_drag_stops_resizing(cx: &mut TestAppContext) {
        let (cx, state, _) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(boundary + px(10.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        assert!(state.read_with(cx, |state, _| state.is_resizing()));

        state.update(cx, |state, _| state.clear());
        assert!(!state.read_with(cx, |state, _| state.is_resizing()));
    }

    /// Panels that go away while a divider is dragged, such as a pane that
    /// closes itself, take the drag of their divider with them.
    #[gpui::test]
    fn removing_panels_mid_drag_stops_resizing(cx: &mut TestAppContext) {
        struct Panels(usize);

        impl Render for Panels {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(400.))
                    .h(px(100.))
                    .child(h_resizable("panels").children((0..self.0).map(|ix| {
                        resizable_panel().child(
                            div()
                                .size_full()
                                .debug_selector(move || format!("panel-{ix}")),
                        )
                    })))
            }
        }

        let (view, cx) = cx.add_window_view(|_, _| Panels(3));
        redraw(cx);
        redraw(cx);
        let edge = cx.debug_bounds("panel-2").unwrap().left();
        let at = |x| point(x, px(50.));
        cx.simulate_mouse_down(at(edge - px(2.)), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            at(edge + px(10.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        redraw(cx);
        assert!(cx.update(|_, cx| cx.has_active_drag()));

        view.update(cx, |view, cx| {
            view.0 = 1;
            cx.notify();
        });
        redraw(cx);
        cx.simulate_mouse_move(
            at(edge + px(20.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        redraw(cx);
        assert_eq!(cx.debug_bounds("panel-0").unwrap().size.width, px(400.));
    }

    #[gpui::test]
    fn losing_the_button_or_leaving_the_window_ends_the_drag(cx: &mut TestAppContext) {
        for exit in [false, true] {
            let (cx, state, resizes) = harness(cx);
            let edge = cx.debug_bounds("second-panel").unwrap().left();
            let at = |x| point(x, px(50.));
            cx.simulate_mouse_down(at(edge - px(2.)), MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(at(px(220.)), Some(MouseButton::Left), Modifiers::default());
            redraw(cx);
            assert!(cx.update(|_, cx| cx.has_active_drag()));
            assert_eq!(
                widths(cx, ["first-panel", "second-panel"]),
                [px(220.), px(180.)]
            );

            if exit {
                cx.simulate_event(gpui::MouseExitEvent::default());
            } else {
                cx.simulate_mouse_move(at(px(260.)), None, Modifiers::default());
            }
            redraw(cx);
            assert!(!cx.update(|_, cx| cx.has_active_drag()));
            state.read_with(cx, |state, _| {
                assert!(!state.is_resizing());
                assert_eq!(state.sizes(), &vec![px(220.), px(180.)]);
            });
            assert_eq!(resizes.get(), 1);
        }
    }

    #[gpui::test]
    fn stopping_the_drag_ends_resizing(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(220.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        assert!(state.read_with(cx, |state, _| state.is_resizing()));

        // No mouse up follows a cancelled drag.
        cx.update(|window, cx| {
            cx.stop_active_drag(window);
            window.draw(cx).clear(cx);
        });
        let sizes = state.read_with(cx, |state, _| {
            assert!(!state.is_resizing());
            state.sizes().clone()
        });
        assert_eq!(resizes.get(), 1);

        // Moving the mouse afterwards no longer resizes.
        cx.simulate_mouse_move(
            point(px(260.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        assert_eq!(state.read_with(cx, |state, _| state.sizes().clone()), sizes);
        assert_eq!(resizes.get(), 1);
    }

    /// Reports every state its divider is rendered in, so a drag can be watched
    /// from outside the handle.
    ///
    /// `covered` lays an occluding overlay over the whole group after it, the
    /// way a sheet's backdrop or a toast would sit over a dock.
    struct HandleStateHarness {
        seen: Rc<RefCell<Vec<ResizeHandleState>>>,
        covered: bool,
    }

    impl Render for HandleStateHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            div()
                .relative()
                .w(px(400.))
                .h(px(100.))
                .child(
                    h_resizable("handle-state")
                        .with_handle_appearance(Rc::new(
                            move |handle: &ResizeHandleContext, _: &mut Window, _: &mut App| {
                                let mut seen = seen.borrow_mut();
                                if seen.last() != Some(&handle.state()) {
                                    seen.push(handle.state());
                                }
                                // Nothing painted: this renderer is here to watch.
                                None
                            },
                        ))
                        .child(resizable_panel().size(px(150.)).child(div().size_full()))
                        .child(
                            resizable_panel()
                                .size(px(250.))
                                .child(div().size_full().debug_selector(|| "hs-second".into())),
                        ),
                )
                .when(self.covered, |this| {
                    this.child(div().absolute().inset_0().occlude())
                })
        }
    }

    /// A handle under something else does not answer the pointer.
    ///
    /// The listeners used to test the pointer against the handle's bounds,
    /// which read true through anything painted over it: a divider under a
    /// sheet's backdrop lit up as the pointer crossed where it lay, and a
    /// press there counted as a press on the handle. They ask the hitbox now,
    /// and an occluding element in front of it answers for it.
    #[gpui::test]
    fn a_covered_handle_stays_idle(cx: &mut TestAppContext) {
        let seen: Rc<RefCell<Vec<ResizeHandleState>>> = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let seen = seen.clone();
            move |_, _| HandleStateHarness {
                seen,
                covered: true,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let boundary = cx.debug_bounds("hs-second").unwrap().left();
        let on_handle = point(boundary - px(2.), px(50.));
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.simulate_mouse_move(on_handle, None, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_down(on_handle, MouseButton::Left, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_up(on_handle, MouseButton::Left, Modifiers::default());
        draw(cx);

        assert_eq!(*seen.borrow(), vec![ResizeHandleState::Idle]);
    }

    #[gpui::test]
    fn a_handle_reports_the_press_and_the_drag_to_its_renderer(cx: &mut TestAppContext) {
        let seen: Rc<RefCell<Vec<ResizeHandleState>>> = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let seen = seen.clone();
            move |_, _| HandleStateHarness {
                seen,
                covered: false,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let boundary = cx.debug_bounds("hs-second").unwrap().left();
        let on_handle = point(boundary - px(2.), px(50.));
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.simulate_mouse_move(on_handle, None, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_down(on_handle, MouseButton::Left, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_move(
            point(px(260.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        draw(cx);
        cx.simulate_mouse_up(
            point(px(390.), px(90.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);

        // Every one of these frames used to render `Idle`: the listeners wrote
        // their progress into a copy of the handle's state, so no renderer ever
        // saw a press, and `is_active` never once read true.
        assert_eq!(
            *seen.borrow(),
            vec![
                ResizeHandleState::Idle,
                ResizeHandleState::Hovered,
                ResizeHandleState::Pressed,
                ResizeHandleState::Dragging,
                ResizeHandleState::Idle,
            ]
        );
    }

    struct SizedGroupHarness;

    impl Render for SizedGroupHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(400.))
                .h(px(100.))
                .child(
                    h_resizable("sized-resizable").size(px(40.)).child(
                        resizable_panel()
                            .child(div().size_full().debug_selector(|| "sized-panel".into())),
                    ),
                )
        }
    }

    #[gpui::test]
    fn a_group_size_binds_the_cross_axis(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SizedGroupHarness);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let panel = cx.debug_bounds("sized-panel").unwrap();
        assert_eq!(panel.size.width, px(400.));
        assert_eq!(panel.size.height, px(40.));
    }

    #[gpui::test]
    fn initial_drag_move_resizes_horizontal_panel_immediately(cx: &mut TestAppContext) {
        let (cx, state, resizes) = harness(cx);
        let boundary = cx.debug_bounds("second-panel").unwrap().left();
        let initial_sizes = state.read_with(cx, |state, _| state.sizes().clone());
        assert_eq!(initial_sizes, vec![px(150.), px(250.)]);

        // Press on the handle, then cross the drag threshold in a single move.
        // Without applying the pointer position inside `on_drag`, the panel would
        // remain at its initial size until a second move event arrived.
        cx.simulate_mouse_down(
            point(boundary - px(2.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(210.), px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );

        state.read_with(cx, |state, _| {
            assert!(state.is_resizing());
            assert_eq!(state.sizes(), &vec![px(210.), px(190.)]);
        });
        assert_eq!(resizes.get(), 0);

        cx.simulate_mouse_up(
            point(px(210.), px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(resizes.get(), 1);
    }

    struct VerticalDragHarness {
        state: gpui::Entity<ResizableState>,
    }

    impl Render for VerticalDragHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(100.)).h(px(400.)).child(
                v_resizable("vertical-initial-drag")
                    .with_state(&self.state)
                    .child(
                        resizable_panel()
                            .size(px(150.))
                            .child(div().size_full().debug_selector(|| "v-first-panel".into())),
                    )
                    .child(
                        resizable_panel()
                            .size(px(250.))
                            .child(div().size_full().debug_selector(|| "v-second-panel".into())),
                    ),
            )
        }
    }

    #[gpui::test]
    fn initial_drag_move_resizes_vertical_panel_immediately(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| ResizableState::default()));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| VerticalDragHarness { state }
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        let boundary = cx.debug_bounds("v-second-panel").unwrap().top();
        cx.simulate_mouse_down(
            point(px(50.), boundary - px(2.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(50.), px(220.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );

        state.read_with(cx, |state, _| {
            assert!(state.is_resizing());
            assert_eq!(state.sizes(), &vec![px(220.), px(180.)]);
        });
    }
}
