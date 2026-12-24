//! Selected text a virtual list stopped drawing.
//!
//! A virtual list draws only the rows in view, so a row that scrolls out leaves
//! the window exactly like one that was removed: its elements are gone, and so
//! is any state they kept. The two differ in where the row went. The rows still
//! drawn tell how far the list moved, and a row that a scroll moved with them
//! past the edge of the viewport was scrolled out, while one that would still
//! be in view was removed.
//!
//! A selected participant that was scrolled out stays registered at the place
//! it moved to, so the selection keeps its ends and its text. It gives way to
//! the row drawn again under the same element id with the same text.
//!
//! The rows have to be followed from frame to frame for this. A jump that
//! leaves none of the previous rows in view does not tell which rows it
//! skipped, and rows that move without a wheel or a finger, as when the
//! application scrolls, may do so because others were removed. A selection that
//! needs a row lost this way is cleared rather than copied with a hole.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui::{AnyEntity, App, Bounds, Entity, EntityId, GlobalElementId, Pixels, Point, WeakEntity};

use super::{
    ParticipantRegistration, SelectableTextState, SelectionEdge, SelectionEndpoint,
    TextSelectionCoverage, TextSelectionSnapshot, WindowSelectionState,
};

/// Slack for a row laid out on a fraction of a pixel.
const EDGE_TOLERANCE: Pixels = gpui::px(1.);

/// How long a scroll may take to show. One that scrolled nothing draws no
/// frame, and must not explain what a later one finds.
const SCROLL_FRAME_LIMIT: Duration = Duration::from_millis(250);

/// Where a participant scrolled out of view went.
#[derive(Clone, Copy)]
pub(super) struct ScrolledOut {
    /// How far it moved since it last painted.
    pub(super) offset: Point<Pixels>,
    /// The viewport it scrolled out of.
    pub(super) viewport: Bounds<Pixels>,
    /// Whether it comes before the rows in view in paint order.
    leads: bool,
    /// How many elements it shares with the rows of its list.
    depth: usize,
}

/// Where a participant was when the last frame finished.
#[derive(Clone, Copy)]
pub(super) struct SettledGeometry {
    origin: Point<Pixels>,
    viewport: Bounds<Pixels>,
}

/// Holds what a selected participant copies from, which its element drops as
/// soon as the row is no longer drawn.
pub(super) struct KeptParticipant {
    _participant: Entity<SelectableTextState>,
    _owner: Option<AnyEntity>,
}

impl KeptParticipant {
    fn new(participant: &Entity<SelectableTextState>, cx: &App) -> Option<Self> {
        let state = participant.read(cx);
        let owner = match &state.content {
            Some(content) => Some((content.owner)(cx)?),
            // Its callback may read what the row takes with it.
            None if state.copy.is_some() => return None,
            None => None,
        };
        Some(Self {
            _participant: participant.clone(),
            _owner: owner,
        })
    }
}

/// What following the rows that scrolled out found in a finished frame.
#[derive(Default)]
pub(super) struct FollowedRows {
    /// Text the selection needs is gone, or can no longer be followed.
    pub(super) lost: bool,
    /// The participants drawn again as new ones, each with its replacement.
    pub(super) returned: Vec<(EntityId, WeakEntity<SelectableTextState>)>,
}

/// A participant drawn in both of the last two frames.
struct Survivor<'a> {
    path: &'a GlobalElementId,
    before: SettledGeometry,
    delta: Point<Pixels>,
    viewport: Bounds<Pixels>,
    document_order: u64,
}

impl Survivor<'_> {
    fn moved(&self) -> bool {
        self.delta != Point::default()
    }
}

impl ParticipantRegistration {
    pub(super) fn is_scrolled_out(&self) -> bool {
        self.scrolled_out.is_some()
    }

    /// How far the participant moved since it last painted.
    pub(super) fn offset(&self) -> Point<Pixels> {
        self.scrolled_out
            .map(|scrolled_out| scrolled_out.offset)
            .unwrap_or_default()
    }

    /// The participant's bounds in window coordinates, wherever it is now.
    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        self.registration.bounds + self.offset()
    }

    pub(super) fn viewport(&self) -> Bounds<Pixels> {
        self.scrolled_out.map_or_else(
            || self.registration.hitbox.content_mask.bounds,
            |scrolled_out| scrolled_out.viewport,
        )
    }

    pub(super) fn settle(&mut self) {
        self.settled = Some(SettledGeometry {
            origin: self.bounds().origin,
            viewport: self.viewport(),
        });
    }
}

impl WindowSelectionState {
    /// Keeps what the selected participants copy from while they may scroll
    /// out of view: every one during a drag, which may still reach it.
    pub(super) fn keep_selected_participants(&self, cx: &App) {
        let active = self.is_active();
        for participant in self.participants.borrow_mut().values_mut() {
            if participant.is_scrolled_out() || (!active && participant.kept.is_none()) {
                continue;
            }
            let selected = active
                .then(|| participant.participant.upgrade())
                .flatten()
                .filter(|selected| {
                    let selected = selected.read(cx);
                    participant.registration.path.is_some()
                        && !selected.local_selection
                        && (self.is_selecting || selected.snapshot.is_some())
                });
            match selected {
                Some(selected) if participant.kept.is_none() => {
                    participant.kept = KeptParticipant::new(&selected, cx).map(std::rc::Rc::new);
                }
                Some(_) => {}
                None => participant.kept = None,
            }
        }
    }

    /// Moves the participants scrolled out of view along with the rows still
    /// drawn, matches those drawn again, and takes the ones that just scrolled
    /// out off `stale`.
    pub(super) fn follow_scrolled_out(
        &self,
        stale: &mut Vec<(EntityId, WeakEntity<SelectableTextState>)>,
        cx: &App,
    ) -> FollowedRows {
        let scrolled = self
            .scrolled_at
            .take()
            .is_some_and(|at| cx.background_executor().now() - at < SCROLL_FRAME_LIMIT);
        let mut participants = self.participants.borrow_mut();
        if !self.is_active() {
            participants.retain(|_, participant| !participant.is_scrolled_out());
            return FollowedRows::default();
        }
        let following = participants
            .values()
            .any(ParticipantRegistration::is_scrolled_out);
        if !following && stale.is_empty() {
            return FollowedRows::default();
        }

        let mut followed = FollowedRows {
            lost: false,
            returned: self.match_returned(&mut participants, cx),
        };
        let departed = stale.iter().map(|(id, _)| *id).collect::<HashSet<_>>();
        let registrations = participants
            .iter()
            .filter(|(id, participant)| !participant.is_scrolled_out() && !departed.contains(*id))
            .filter_map(|(_, participant)| {
                Some((
                    participant.registration.clone(),
                    participant.settled?,
                    participant.document_order,
                ))
            })
            .collect::<Vec<_>>();
        let survivors = registrations
            .iter()
            .filter_map(|(registration, before, document_order)| {
                Some(Survivor {
                    path: registration.path.as_ref()?,
                    before: *before,
                    delta: registration.bounds.origin - before.origin,
                    viewport: registration.hitbox.content_mask.bounds,
                    document_order: *document_order,
                })
            })
            .collect::<Vec<_>>();
        let is_selected = |participant: &ParticipantRegistration| {
            participant
                .participant
                .upgrade()
                .is_some_and(|participant| participant.read(cx).snapshot.is_some())
        };

        // The rows already out of view, on one side of a viewport together,
        // move with the row in view next to them.
        type Movement = Option<(Point<Pixels>, Bounds<Pixels>)>;
        let mut movements: Vec<((Bounds<Pixels>, bool, usize), Movement)> = Vec::new();
        let mut removed = Vec::new();
        for (id, participant) in participants.iter_mut() {
            let Some(mut scrolled_out) = participant.scrolled_out else {
                continue;
            };
            let is_endpoint = self.is_endpoint(*id);
            let is_selected = is_selected(participant);
            if !is_endpoint && !is_selected && !self.is_selecting {
                removed.push(*id);
                continue;
            }
            let (Some(path), Some(settled)) = (&participant.registration.path, participant.settled)
            else {
                continue;
            };
            let above = settled.origin.y < scrolled_out.viewport.top();
            let key = (scrolled_out.viewport, above, scrolled_out.depth);
            let known = movements.iter().find(|(known, _)| *known == key);
            let movement = known.map(|(_, movement)| *movement).unwrap_or_else(|| {
                let movement =
                    movement_of_list(path, settled, scrolled_out.depth, scrolled, &survivors);
                movements.push((key, movement));
                movement
            });
            let Some((delta, viewport)) = movement else {
                followed.lost |= is_endpoint || is_selected;
                removed.push(*id);
                continue;
            };
            scrolled_out.offset += delta;
            scrolled_out.viewport = viewport;
            participant.scrolled_out = Some(scrolled_out);
            // Back in view, yet not drawn: the list no longer has it.
            if is_shown(participant.bounds(), viewport) {
                followed.lost |= is_endpoint;
                removed.push(*id);
            }
        }
        for id in removed {
            participants.remove(&id);
        }

        let end_orders = self
            .endpoints()
            .filter_map(|end| Some(participants.get(&end.entity_id()?)?.document_order))
            .collect::<Vec<_>>();
        let mut following = following;
        let mut missing = false;
        stale.retain(|(id, _)| {
            let is_endpoint = self.is_endpoint(*id);
            let Some(participant) = participants.get_mut(id) else {
                return true;
            };
            let is_selected = is_selected(participant) || is_endpoint;
            if !is_selected && !self.is_selecting {
                return true;
            }
            let departure = participant
                .registration
                .path
                .as_ref()
                .zip(participant.settled)
                .map(|(path, settled)| {
                    departure(path, settled, participant.bounds(), scrolled, &survivors)
                })
                .unwrap_or(Departure::Unknown);
            let order = participant.document_order;
            match departure {
                Departure::Removed => return true,
                Departure::ScrolledOut {
                    neighbor,
                    depth,
                    viewport,
                } if participant.kept.is_some() => {
                    let neighbor = &survivors[neighbor];
                    participant.scrolled_out = Some(ScrolledOut {
                        offset: neighbor.delta,
                        viewport,
                        leads: order < neighbor.document_order,
                        depth,
                    });
                    following = true;
                    return false;
                }
                // A drag only comes to need a row it passed on its way from
                // the end it holds.
                Departure::ScrolledOut { neighbor, .. } => {
                    let beside = survivors[neighbor].document_order;
                    missing |= is_selected
                        || end_orders
                            .iter()
                            .any(|end| (*end < order) == (order < beside) && *end != order);
                }
                Departure::Unknown => missing = true,
            }
            true
        });
        // The text between the rows out of view and those in view would have a
        // hole where these were.
        followed.lost |= missing && (following || scrolled);
        followed
    }

    /// Replaces the participants scrolled out of view that are drawn again
    /// under new handles, each taking over the place of the one it replaces.
    fn match_returned(
        &self,
        participants: &mut HashMap<EntityId, ParticipantRegistration>,
        cx: &App,
    ) -> Vec<(EntityId, WeakEntity<SelectableTextState>)> {
        let mut scrolled_out = participants
            .iter()
            .filter(|(_, participant)| participant.is_scrolled_out())
            .filter_map(|(id, participant)| Some((participant.registration.path.clone()?, *id)))
            .collect::<HashMap<_, _>>();
        if scrolled_out.is_empty() {
            return Vec::new();
        }
        let generation = self.frame_generation.get();
        let matches = participants
            .iter()
            .filter(|(_, participant)| {
                participant.generation == generation && participant.settled.is_none()
            })
            .filter_map(|(id, participant)| {
                let path = participant.registration.path.as_ref()?;
                let previous = *scrolled_out.get(path)?;
                let old = participants[&previous].participant.upgrade()?;
                let new = participant.participant.upgrade()?;
                if participants[&previous].registration.scope != participant.registration.scope
                    || !old.read(cx).has_same_text(new.read(cx), cx)
                {
                    return None;
                }
                scrolled_out.remove(path);
                Some((previous, *id))
            })
            .collect::<Vec<_>>();
        matches
            .into_iter()
            .filter_map(|(previous, id)| {
                let previous_participant = participants.remove(&previous)?;
                let participant = participants.get_mut(&id)?;
                participant.settled = previous_participant.settled;
                participant.is_ordered = previous_participant.is_ordered;
                participant.document_order = previous_participant.document_order;
                Some((previous, participant.participant.clone()))
            })
            .collect()
    }

    /// Moves the ends of the selection to the participants that took over.
    pub(super) fn adopt_returned(
        &mut self,
        returned: Vec<(EntityId, WeakEntity<SelectableTextState>)>,
        cx: &App,
    ) {
        for (previous, participant) in returned {
            let resolver = participant
                .upgrade()
                .and_then(|participant| participant.read(cx).content_key_resolver.clone());
            let unit = self
                .unit
                .iter_mut()
                .flat_map(|unit| [&mut unit.start, &mut unit.end]);
            for endpoint in [
                self.anchor.as_mut(),
                self.cursor.as_mut(),
                self.pending_extension_anchor.as_mut(),
            ]
            .into_iter()
            .flatten()
            .chain(unit)
            {
                if endpoint.entity_id() != Some(previous) {
                    continue;
                }
                endpoint.participant = Some(participant.clone());
                endpoint.content_key_resolver = endpoint
                    .content_key_resolver
                    .take()
                    .and_then(|(_, point)| Some((resolver.clone()?, point)));
            }
        }
    }

    /// Forgets the participants out of view, which only the selection keeps.
    pub(super) fn drop_scrolled_out(&mut self) {
        for participant in self.participants.get_mut().values_mut() {
            participant.kept = None;
        }
        self.participants
            .get_mut()
            .retain(|_, participant| !participant.is_scrolled_out());
    }

    /// Moves the points of `snapshot` to where `participant`, now out of view,
    /// last painted, which is where it reads its text from.
    ///
    /// An end in another participant only tells that all the text on its side
    /// is selected. The row may have scrolled past that end, as under a header
    /// the selection starts in.
    pub(super) fn project_out_of_view(
        &self,
        id: EntityId,
        participant: &ParticipantRegistration,
        snapshot: &mut TextSelectionSnapshot,
    ) {
        const BEYOND: Pixels = gpui::px(1e5);
        let is_anchor = snapshot.anchor.entity_id() == Some(id);
        let coverage = snapshot.coverage;
        let Some(points) = snapshot.window_points.as_mut() else {
            return;
        };
        points.anchor -= participant.offset();
        points.cursor -= participant.offset();
        if !self.ends_are_ordered() {
            return;
        }
        let bounds = participant.registration.bounds;
        let before = bounds.origin - gpui::point(BEYOND, BEYOND);
        let after = bounds.bottom_right() + gpui::point(BEYOND, BEYOND);
        let other_end = if is_anchor {
            &mut points.cursor
        } else {
            &mut points.anchor
        };
        match coverage {
            TextSelectionCoverage::Bounded => {}
            TextSelectionCoverage::FromStart => *other_end = before,
            TextSelectionCoverage::ToEnd => *other_end = after,
            TextSelectionCoverage::Full => (points.anchor, points.cursor) = (before, after),
        }
    }

    /// Stops an end that scrolled out of view at the edge of its list where it
    /// would pass the other end, as one under a header the selection starts in.
    pub(super) fn hold_out_of_view_ends(
        &self,
        mut anchor: Point<Pixels>,
        mut cursor: Point<Pixels>,
    ) -> (Point<Pixels>, Point<Pixels>) {
        let participants = self.participants.borrow();
        let owner = |end: &Option<SelectionEndpoint>| participants.get(&end.as_ref()?.entity_id()?);
        let (Some(anchor_owner), Some(cursor_owner)) = (owner(&self.anchor), owner(&self.cursor))
        else {
            return (anchor, cursor);
        };
        let passed = match anchor_owner
            .document_order
            .cmp(&cursor_owner.document_order)
        {
            Ordering::Less => cursor.y < anchor.y,
            Ordering::Greater => cursor.y > anchor.y,
            Ordering::Equal => false,
        };
        if passed {
            for (owner, end) in [(anchor_owner, &mut anchor), (cursor_owner, &mut cursor)] {
                if let Some(scrolled_out) = owner.scrolled_out {
                    let viewport = scrolled_out.viewport;
                    end.y = end.y.clamp(viewport.top(), viewport.bottom());
                }
            }
        }
        (anchor, cursor)
    }

    /// Whether the document order tells which end of the selection is first.
    /// Participants that were given no order all share the same one.
    fn ends_are_ordered(&self) -> bool {
        let participants = self.participants.borrow();
        let order = |end: &Option<SelectionEndpoint>| {
            Some(
                participants
                    .get(&end.as_ref()?.entity_id()?)?
                    .document_order,
            )
        };
        order(&self.anchor) != order(&self.cursor)
    }

    /// The end of the selection at `edge`, if it is out of view.
    pub(super) fn scrolled_out_end(&self, edge: SelectionEdge) -> Option<SelectionEndpoint> {
        let points = self.snapshot()?.window_points()?;
        let (anchor, cursor) = (points.anchor(), points.cursor());
        let anchor_first = (anchor.y, anchor.x) <= (cursor.y, cursor.x);
        let end = if anchor_first == (edge == SelectionEdge::Start) {
            self.anchor.as_ref()
        } else {
            self.cursor.as_ref()
        }?;
        self.participants
            .borrow()
            .get(&end.entity_id()?)?
            .is_scrolled_out()
            .then(|| end.clone())
    }

    pub(super) fn scrolled_out_participants(&self) -> Vec<(EntityId, ParticipantRegistration)> {
        self.participants
            .borrow()
            .iter()
            .filter(|(_, participant)| participant.is_scrolled_out())
            .map(|(id, participant)| (*id, participant.clone()))
            .collect()
    }

    /// The participants painted this frame in paint order, with those scrolled
    /// out of view before or after the rows of their list.
    pub(super) fn with_scrolled_out(
        painted: Vec<EntityId>,
        participants: &HashMap<EntityId, ParticipantRegistration>,
    ) -> Vec<EntityId> {
        let mut scrolled_out = participants
            .iter()
            .filter(|(_, participant)| participant.registration.paint_order)
            .filter_map(|(id, participant)| {
                Some((
                    participant.document_order,
                    participant.scrolled_out?.leads,
                    *id,
                ))
            })
            .collect::<Vec<_>>();
        if scrolled_out.is_empty() {
            return painted;
        }
        scrolled_out.sort_unstable();
        // The order each had in the last complete frame. A row that is new has
        // none: it entered between the rows out of view and those that stayed.
        let known = painted
            .iter()
            .map(|id| {
                participants
                    .get(id)
                    .filter(|participant| participant.is_ordered)
                    .map(|participant| participant.document_order)
            })
            .collect::<Vec<_>>();
        let mut places = scrolled_out
            .into_iter()
            .map(|(order, leads, id)| {
                let mut place = if leads {
                    let next = known
                        .iter()
                        .position(|known| known.is_some_and(|known| known > order));
                    next.unwrap_or(known.len())
                } else {
                    let previous = known
                        .iter()
                        .rposition(|known| known.is_some_and(|known| known < order));
                    previous.map_or(0, |previous| previous + 1)
                };
                if leads {
                    while place > 0 && known[place - 1].is_none() {
                        place -= 1;
                    }
                } else {
                    while place < known.len() && known[place].is_none() {
                        place += 1;
                    }
                }
                (place, leads, order, id)
            })
            .collect::<Vec<_>>();
        places.sort_unstable_by_key(|(place, leads, order, _)| (*place, *leads, *order));
        let mut places = places.into_iter().peekable();
        let mut ordered = Vec::with_capacity(painted.len() + places.len());
        for (ix, id) in painted.into_iter().map(Some).chain([None]).enumerate() {
            while let Some((.., scrolled_out)) = places.next_if(|(place, ..)| *place <= ix) {
                ordered.push(scrolled_out);
            }
            ordered.extend(id);
        }
        ordered
    }

    fn is_endpoint(&self, id: EntityId) -> bool {
        self.endpoints()
            .any(|endpoint| endpoint.entity_id() == Some(id))
    }
}

/// Why a participant is no longer drawn.
enum Departure {
    /// It would still be in view.
    Removed,
    ScrolledOut {
        neighbor: usize,
        depth: usize,
        viewport: Bounds<Pixels>,
    },
    Unknown,
}

/// Tells why the row at `path`, last painted at `bounds`, is no longer drawn.
fn departure(
    path: &GlobalElementId,
    settled: SettledGeometry,
    bounds: Bounds<Pixels>,
    scrolled: bool,
    survivors: &[Survivor],
) -> Departure {
    // Text that stands still while a list scrolls, such as its header, tells
    // nothing about the rows.
    let Some((neighbor, depth)) = nearest_survivor(path, settled, 0, scrolled, survivors) else {
        return Departure::Unknown;
    };
    let row = &survivors[neighbor];
    let viewport = viewport_of_list(row, settled.viewport, depth, path, scrolled, survivors);
    if !is_outside(bounds + row.delta, viewport) {
        return Departure::Removed;
    }
    // Removing the first rows in view moves the others up as a scroll would,
    // and a row that was out of view before may be removed there.
    let resized =
        !row.moved() && row.before.viewport == settled.viewport && row.viewport != settled.viewport;
    if scrolled || resized {
        Departure::ScrolledOut {
            neighbor,
            depth,
            viewport,
        }
    } else {
        Departure::Unknown
    }
}

/// How far the list that the row at `path` scrolled out of moved this frame,
/// and its viewport now. `None` when none of its rows were drawn throughout.
fn movement_of_list(
    path: &GlobalElementId,
    settled: SettledGeometry,
    depth: usize,
    scrolled: bool,
    survivors: &[Survivor],
) -> Option<(Point<Pixels>, Bounds<Pixels>)> {
    if let Some((row, _)) = nearest_survivor(path, settled, depth, scrolled, survivors) {
        let row = &survivors[row];
        let viewport = viewport_of_list(row, settled.viewport, depth, path, scrolled, survivors);
        return Some((row.delta, viewport));
    }
    nearest_survivor(path, settled, depth, false, survivors)
        .map(|_| (Point::default(), settled.viewport))
}

/// The viewport, `before` until now, of the list `row` is in. A row that clips
/// its own text reports that clip instead, and then the rows together tell.
fn viewport_of_list(
    row: &Survivor,
    before: Bounds<Pixels>,
    depth: usize,
    path: &GlobalElementId,
    scrolled: bool,
    survivors: &[Survivor],
) -> Bounds<Pixels> {
    if row.before.viewport == before {
        return row.viewport;
    }
    if !scrolled {
        return before;
    }
    survivors
        .iter()
        .filter(|row| row.moved() && common_ancestors(row.path, path) >= depth)
        .fold(row.viewport, |viewport, row| viewport.union(&row.viewport))
}

/// The row still drawn that is most closely related to the one at `path`, by
/// the elements around both, and of those the nearest to it, with how many
/// elements they share.
fn nearest_survivor(
    path: &GlobalElementId,
    settled: SettledGeometry,
    depth: usize,
    moved: bool,
    survivors: &[Survivor],
) -> Option<(usize, usize)> {
    let distance = |survivor: &Survivor| {
        let gap = survivor.before.origin - settled.origin;
        f32::from(gap.x.abs() + gap.y.abs())
    };
    survivors
        .iter()
        .enumerate()
        .filter(|(_, survivor)| !moved || survivor.moved())
        .map(|(ix, survivor)| {
            (
                ix,
                common_ancestors(survivor.path, path),
                distance(survivor),
            )
        })
        .filter(|(_, common, _)| *common >= depth)
        .max_by(|a, b| a.1.cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(ix, common, _)| (ix, common))
}

fn common_ancestors(a: &GlobalElementId, b: &GlobalElementId) -> usize {
    a.iter().zip(b.iter()).take_while(|(a, b)| a == b).count()
}

/// Whether a list no longer draws a row at `bounds`, no part of it being in
/// view.
fn is_outside(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    bounds.bottom() <= viewport.top() + EDGE_TOLERANCE
        || bounds.top() >= viewport.bottom() - EDGE_TOLERANCE
        || bounds.right() <= viewport.left() + EDGE_TOLERANCE
        || bounds.left() >= viewport.right() - EDGE_TOLERANCE
}

/// Whether so much of `bounds` is in view that a list must draw it, even when
/// rows between it and the viewport changed their height meanwhile.
fn is_shown(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    let shown = |start: Pixels, end: Pixels, from: Pixels, to: Pixels| {
        end.min(to) - start.max(from) > (end - start).min(to - from) / 2.
    };
    shown(
        bounds.top(),
        bounds.bottom(),
        viewport.top(),
        viewport.bottom(),
    ) && shown(
        bounds.left(),
        bounds.right(),
        viewport.left(),
        viewport.right(),
    )
}
