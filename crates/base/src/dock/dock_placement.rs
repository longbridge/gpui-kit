//! Pure size arithmetic for resizing one dock (left/right/bottom), and the
//! dock's runtime state (open/collapsible/size/resizing).
//!
//! This module decides *how big a dock is allowed to be*. It draws nothing:
//! the resize-handle chrome and collapsed/expanded presentation live in
//! `crates/component`.

use gpui::{Bounds, Pixels, Point, Size, px, size};

use crate::PANEL_MIN_SIZE;

use super::state::DockPlacement;

/// Pure arithmetic for resizing one dock. The caller supplies the area
/// bounds and the opposite dock's size; base does not reach across entities
/// to find them — the original `Dock::resize` read sibling dock sizes
/// straight off the (application-owned) `DockArea` entity, which base has no
/// way to do.
#[derive(Clone, Copy, Debug)]
pub struct DockSizing {
    placement: DockPlacement,
    area: Bounds<Pixels>,
    opposite_dock_size: Pixels,
    center_min_size: Size<Pixels>,
}

impl DockSizing {
    pub fn new(placement: DockPlacement) -> Self {
        Self {
            placement,
            area: Bounds::default(),
            opposite_dock_size: px(0.),
            center_min_size: size(PANEL_MIN_SIZE, PANEL_MIN_SIZE),
        }
    }

    /// Set the full area bounds (origin and size). Needed whenever the
    /// dock's placement depends on the area's origin, e.g. a bottom dock
    /// measuring from the area's bottom edge.
    pub fn with_area_bounds(mut self, area: Bounds<Pixels>) -> Self {
        self.area = area;
        self
    }

    /// Set only the area's width, leaving its origin and height untouched.
    /// Convenient for left/right dock clamping, which only reads
    /// `area.size.width`.
    pub fn with_area_width(mut self, width: Pixels) -> Self {
        self.area.size.width = width;
        self
    }

    /// Set only the area's height, leaving its origin and width untouched.
    /// Convenient for bottom dock clamping, which only reads
    /// `area.size.height`.
    pub fn with_area_height(mut self, height: Pixels) -> Self {
        self.area.size.height = height;
        self
    }

    /// Set the size of the dock on the opposite side (right, for a left
    /// dock; left, for a right dock). Bottom docks have no opposite side.
    pub fn with_opposite_dock_size(mut self, size: Pixels) -> Self {
        self.opposite_dock_size = size;
        self
    }

    /// Set the minimum space reserved for the center region during a dock
    /// resize drag.
    ///
    /// Defaults to [`PANEL_MIN_SIZE`] on each axis. Side docks read `width`;
    /// bottom docks read `height`. Negative components are floored at zero.
    pub(crate) fn with_center_min_size(mut self, center_min_size: Size<Pixels>) -> Self {
        self.center_min_size = size(
            center_min_size.width.max(px(0.)),
            center_min_size.height.max(px(0.)),
        );
        self
    }

    /// The dock size the pointer implies, before clamping.
    ///
    /// `DockPlacement::Center` names the canvas, which has no edge to measure
    /// from and no dock size, so it answers zero. Both this and [`Self::clamp`]
    /// are public and take a `pub` enum, so a caller can name that variant; a
    /// base-layer arithmetic helper must not panic a desktop application over
    /// it. [`DockPlacement::axis`] resolves the same variant the same way,
    /// silently rather than by panicking.
    pub fn size_from_pointer(&self, pointer: Point<Pixels>) -> Pixels {
        match self.placement {
            DockPlacement::Left => pointer.x - self.area.left(),
            DockPlacement::Right => self.area.right() - pointer.x,
            DockPlacement::Bottom => self.area.bottom() - pointer.y,
            DockPlacement::Center => px(0.),
        }
    }

    /// Clamp an edge dock's size to the space available after reserving room
    /// for the center and any opposite dock. The opposite dock is not resized
    /// and the dragged dock keeps its own [`PANEL_MIN_SIZE`] floor, so the
    /// center can end up below its reserve when the area is too small for all
    /// three.
    ///
    /// `DockPlacement::Center` constrains nothing, so it hands the size back
    /// unchanged. See [`Self::size_from_pointer`] for why that variant is
    /// answered rather than rejected.
    pub fn clamp(&self, size: Pixels) -> Pixels {
        let max_size = match self.placement {
            DockPlacement::Left | DockPlacement::Right => {
                (self.area.size.width - self.center_min_size.width - self.opposite_dock_size)
                    .max(PANEL_MIN_SIZE)
            }
            DockPlacement::Bottom => {
                (self.area.size.height - self.center_min_size.height).max(PANEL_MIN_SIZE)
            }
            DockPlacement::Center => return size,
        };
        size.clamp(PANEL_MIN_SIZE, max_size)
    }
}

/// Runtime state for one dock: whether it is open, collapsible, its current
/// size, and whether it is mid-resize.
///
/// This does not include the dock's placement or its panel content. `DockArea`
/// owns one of these per dock, paired with that dock's `PaneTree` and keyed
/// by its [`DockPlacement`]; the placement is the key, and the content is the
/// tree.
#[derive(Clone, Copy, Debug)]
pub struct Dock {
    open: bool,
    collapsible: bool,
    size: Pixels,
    live_size: Option<Pixels>,
    resize_start: Option<(Pixels, bool)>,
    resizing: bool,
}

impl Dock {
    /// A dock at `size`, floored like [`Self::set_size`]: a restored layout
    /// can carry any size.
    pub fn new(size: Pixels) -> Self {
        Self {
            open: true,
            collapsible: true,
            size: size.max(PANEL_MIN_SIZE),
            live_size: None,
            resize_start: None,
            resizing: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn is_collapsible(&self) -> bool {
        self.collapsible
    }

    pub fn set_collapsible(&mut self, collapsible: bool) {
        self.collapsible = collapsible;
    }

    pub fn size(&self) -> Pixels {
        self.size
    }

    /// Set the dock's size, never below [`PANEL_MIN_SIZE`].
    ///
    /// The floor is here rather than at the call sites because
    /// `DockArea::set_dock_size` is public and unclamped: a smaller value
    /// would collapse the dock to nothing, the skin clips the resize handle
    /// that would drag it back out, and the collapsed size persists.
    pub fn set_size(&mut self, size: Pixels) {
        self.size = size.max(PANEL_MIN_SIZE);
    }

    /// A size below [`PANEL_MIN_SIZE`] that a drag in progress is showing.
    /// It is never persisted: the drag's release settles it into either a
    /// closed dock or one at the minimum.
    pub(crate) fn live_size(&self) -> Option<Pixels> {
        self.live_size
    }

    pub(crate) fn set_live_size(&mut self, size: Option<Pixels>) {
        self.live_size = size;
    }

    /// Record the `(size, open)` a drag starts from, once per drag, so its
    /// release can tell whether there is anything to persist.
    pub(crate) fn begin_resize(&mut self) {
        self.resize_start.get_or_insert((self.size, self.open));
    }

    pub(crate) fn take_resize_start(&mut self) -> Option<(Pixels, bool)> {
        self.resize_start.take()
    }

    pub fn is_resizing(&self) -> bool {
        self.resizing
    }

    pub fn set_resizing(&mut self, resizing: bool) {
        self.resizing = resizing;
    }
}

#[cfg(test)]
mod dock_tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn a_left_dock_cannot_squeeze_past_the_right_dock() {
        let sizing = DockSizing::new(DockPlacement::Left)
            .with_area_width(px(1000.))
            .with_opposite_dock_size(px(300.));

        assert_eq!(
            sizing.clamp(px(900.)),
            px(1000.) - PANEL_MIN_SIZE - px(300.)
        );
    }

    #[test]
    fn a_dock_never_clamps_below_the_minimum() {
        let sizing = DockSizing::new(DockPlacement::Bottom).with_area_height(px(120.));
        assert_eq!(sizing.clamp(px(1.)), PANEL_MIN_SIZE);
    }

    #[test]
    fn a_bottom_dock_measures_from_the_area_bottom() {
        let sizing = DockSizing::new(DockPlacement::Bottom).with_area_bounds(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(800.), px(600.)),
        });

        assert_eq!(
            sizing.size_from_pointer(point(px(400.), px(400.))),
            px(200.)
        );
    }

    #[test]
    fn a_right_dock_measures_from_the_area_right_edge() {
        let sizing = DockSizing::new(DockPlacement::Right).with_area_bounds(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(800.), px(600.)),
        });

        assert_eq!(sizing.size_from_pointer(point(px(500.), px(0.))), px(300.));
    }

    /// `DockArea::set_dock_size` is public and hands its argument straight
    /// here, so without this floor a caller could collapse a dock to nothing
    /// and persist it that way.
    #[test]
    fn a_dock_never_shrinks_below_the_minimum() {
        let mut dock = Dock::new(px(240.));
        dock.set_size(px(1.));
        assert_eq!(dock.size(), PANEL_MIN_SIZE);

        dock.set_size(px(400.));
        assert_eq!(dock.size(), px(400.), "a size above the floor is kept");
    }

    /// Both are `pub` and take a `pub` enum, so a caller can name the center.
    /// Answering it is what keeps a base arithmetic helper from panicking a
    /// desktop application over a value its own type permits.
    #[test]
    fn the_center_placement_is_answered_rather_than_panicking() {
        let sizing = DockSizing::new(DockPlacement::Center).with_area_bounds(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(800.), px(600.)),
        });

        assert_eq!(sizing.clamp(px(7.)), px(7.), "the center clamps nothing");
        assert_eq!(sizing.size_from_pointer(point(px(400.), px(300.))), px(0.));
    }

    #[test]
    fn dock_state_defaults_to_open_and_collapsible() {
        let dock = Dock::new(px(240.));
        assert!(dock.is_open());
        assert!(dock.is_collapsible());
        assert_eq!(dock.size(), px(240.));
        assert!(!dock.is_resizing());
    }

    #[test]
    fn center_min_size_caps_side_and_bottom_docks_by_axis() {
        let center_min = size(px(400.), px(250.));
        let side = DockSizing::new(DockPlacement::Left)
            .with_area_width(px(1000.))
            .with_opposite_dock_size(px(150.))
            .with_center_min_size(center_min);
        assert_eq!(side.clamp(px(800.)), px(450.));

        let bottom = DockSizing::new(DockPlacement::Bottom)
            .with_area_height(px(600.))
            .with_center_min_size(center_min);
        assert_eq!(bottom.clamp(px(500.)), px(350.));

        // When the area is smaller than the configured minimum, the dock still
        // keeps its own PANEL_MIN_SIZE floor.
        let tight = DockSizing::new(DockPlacement::Right)
            .with_area_width(px(300.))
            .with_center_min_size(center_min);
        assert_eq!(tight.clamp(px(250.)), PANEL_MIN_SIZE);
    }
}
