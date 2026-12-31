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
//! skipped. Once rows of a list are out of view, its first or last rows that go
//! without a wheel or a finger may have been removed, or pushed out by the
//! application or a change of layout. A selection that needs such a row is
//! cleared rather than copied with a hole.
//!
//! The same goes for a row that clips its text itself, as a card or a cell of a
//! table does: only the clip of the list tells which list text is in, and so
//! where it belongs in the copy. Once a drag passed such a row without
//! selecting it, it follows no other rows either.
//!
//! A selection that ends beside the list, in text that does not scroll with it,
//! takes in other rows with every scroll. Its rows are not followed.
//!
//! Text goes for other reasons too, in a list or not: a progress line gives way
//! to a result. The selection then goes on without it, unless it ends there.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui::{AnyEntity, App, Bounds, Entity, EntityId, GlobalElementId, Pixels, Point, WeakEntity};

use super::{
    ParticipantRegistration, SelectableTextState, SelectionEdge, SelectionEndpoint, SelectionSpan,
    TextSelectionSnapshot, WindowSelectionState,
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

#[cfg(test)]
impl ScrolledOut {
    /// One that scrolled out of `viewport` without moving.
    pub(super) fn out_of(viewport: Bounds<Pixels>) -> Self {
        Self {
            offset: Point::default(),
            viewport,
            leads: false,
            depth: 0,
        }
    }
}

/// Where a participant was when the last frame finished.
#[derive(Clone, Copy)]
pub(super) struct SettledGeometry {
    bounds: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
}

/// An end of the selection, wherever it is now.
#[derive(Clone, Copy)]
pub(super) struct SpanEnd {
    pub(super) id: EntityId,
    pub(super) order: u64,
    point: Point<Pixels>,
    /// Where the participant it is in shows, or left the view.
    place: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    /// Whether it is in blank space, and only counted to that participant.
    is_blank: bool,
}

impl SpanEnd {
    pub(super) fn new(
        id: EntityId,
        endpoint: &SelectionEndpoint,
        point: Point<Pixels>,
        participant: &ParticipantRegistration,
    ) -> Self {
        let viewport = participant.viewport();
        Self {
            id,
            order: participant.document_order,
            point,
            place: if participant.is_scrolled_out() {
                viewport
            } else {
                participant.bounds().intersect(&viewport)
            },
            viewport,
            is_blank: is_in_blank_space(endpoint, point, participant),
        }
    }

    /// Where this end was for the participant `id`, now out of view, when that
    /// last painted, which is where it reads its text from.
    ///
    /// Between the rows of one list, or beside it, that is as far as they are
    /// apart now. Text above or below the list, as a header, does not scroll
    /// with it: the row may have moved past, yet comes after it.
    ///
    /// An end in blank space is just where it is, as if the list drew all of its
    /// rows. The text it counts to may be a header, however far down it is.
    fn seen_from(
        &self,
        id: EntityId,
        participant: &ParticipantRegistration,
        scrolled_out: &ScrolledOut,
    ) -> Point<Pixels> {
        const BEYOND: Pixels = gpui::px(1e5);
        let list = scrolled_out.viewport;
        let is_beside = self.place.top() < list.bottom() - EDGE_TOLERANCE
            && list.top() < self.place.bottom() - EDGE_TOLERANCE;
        if self.id == id || self.viewport == list || self.is_blank || is_beside {
            return self.point - scrolled_out.offset;
        }
        let bounds = participant.registration.bounds;
        match self.order.cmp(&participant.document_order) {
            Ordering::Less => bounds.origin - gpui::point(BEYOND, BEYOND),
            Ordering::Equal => self.point - scrolled_out.offset,
            Ordering::Greater => bounds.bottom_right() + gpui::point(BEYOND, BEYOND),
        }
    }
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

    /// Whether this participant scrolled out of the list that draws `row`.
    fn is_out_of_list_of(&self, row: &Self) -> bool {
        self.scrolled_out.is_some_and(|scrolled_out| {
            let (Some(path), Some(row_path)) = (&self.registration.path, &row.registration.path)
            else {
                return false;
            };
            common_ancestors(path, row_path) >= scrolled_out.depth
                && is_clip_of_row(row.viewport(), scrolled_out.viewport)
        })
    }

    pub(super) fn settle(&mut self) {
        self.settled = Some(SettledGeometry {
            bounds: self.bounds(),
            viewport: self.viewport(),
        });
    }
}

impl SelectionSpan {
    /// Moves the points of `snapshot` to where they were for `participant`, now
    /// out of view, when it last painted. It takes from there what it had
    /// highlighted, which need not be all of its text: a row may hold some
    /// beside the selection.
    pub(super) fn project_out_of_view(
        &self,
        id: EntityId,
        participant: &ParticipantRegistration,
        snapshot: &mut TextSelectionSnapshot,
    ) {
        if let Some(points) = snapshot.window_points.as_mut()
            && let Some(scrolled_out) = &participant.scrolled_out
        {
            points.anchor = self.anchor.seen_from(id, participant, scrolled_out);
            points.cursor = self.cursor.seen_from(id, participant, scrolled_out);
        }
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

    /// Tells the frame being drawn whether a scroll led to it.
    pub(super) fn note_scroll_frame(&self, cx: &App) {
        if let Some(at) = self.scrolled_at.take()
            && cx.background_executor().now() - at < SCROLL_FRAME_LIMIT
        {
            self.scrolled.set(true);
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
        self.note_scroll_frame(cx);
        let scrolled = self.scrolled.replace(false);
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
        let mut lists = Vec::<FollowedList>::new();
        if following && !stale.is_empty() {
            for participant in participants.values() {
                if let Some(list) = FollowedList::of(participant)
                    && !lists.iter().any(|known| known.is_same(&list))
                {
                    lists.push(list);
                }
            }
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
                    delta: registration.bounds.origin - before.bounds.origin,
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

        // While a drag goes on its cursor may be anywhere for a moment.
        let ends = [
            self.anchor.as_ref(),
            self.cursor.as_ref().filter(|_| !self.is_selecting),
        ]
        .into_iter()
        .flatten()
        .filter_map(|end| {
            let id = end.entity_id()?;
            let returned = followed.returned.iter().find(|(old, _)| *old == id);
            let id = returned.map_or(id, |(_, new)| new.entity_id());
            let participant = participants.get(&id)?;
            let settled = participant.settled?;
            let path = participant.registration.path.clone();
            if departed.contains(&id) || participant.is_scrolled_out() {
                let path = path?;
                let depth = participant.scrolled_out.map_or(0, |out| out.depth);
                let (delta, viewport) =
                    movement_of_list(&path, settled, depth, scrolled, &survivors)?;
                return Some(EndMovement {
                    path: Some(path),
                    delta,
                    place: viewport,
                    viewport,
                });
            }
            let bounds = participant.bounds();
            Some(EndMovement {
                path,
                delta: bounds.origin - settled.bounds.origin,
                place: bounds.intersect(&participant.viewport()),
                viewport: participant.viewport(),
            })
        })
        .collect::<Vec<_>>();
        let is_adrift = |path: &GlobalElementId, scrolled_out: &ScrolledOut, delta| {
            ends.iter()
                .any(|end| end.is_adrift_of(path, scrolled_out, delta))
        };

        // The rows already out of view, on one side of a viewport together,
        // move with the row in view next to them.
        type Movement = Option<(Point<Pixels>, Bounds<Pixels>, bool)>;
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
            let above = settled.bounds.top() < scrolled_out.viewport.top();
            let key = (scrolled_out.viewport, above, scrolled_out.depth);
            let known = movements.iter().find(|(known, _)| *known == key);
            let movement = known.map(|(_, movement)| *movement).unwrap_or_else(|| {
                let movement =
                    movement_of_list(path, settled, scrolled_out.depth, scrolled, &survivors).map(
                        |(delta, viewport)| {
                            scrolled_out.viewport = viewport;
                            (delta, viewport, is_adrift(path, &scrolled_out, delta))
                        },
                    );
                movements.push((key, movement));
                movement
            });
            let Some((delta, viewport, is_adrift)) = movement else {
                followed.lost |= is_endpoint || is_selected;
                removed.push(*id);
                continue;
            };
            scrolled_out.offset += delta;
            scrolled_out.viewport = viewport;
            participant.scrolled_out = Some(scrolled_out);
            if is_adrift {
                followed.lost |= is_endpoint;
                removed.push(*id);
                continue;
            }
            // Back in view, yet not drawn: the list no longer has it.
            if is_shown(participant.bounds(), viewport) {
                followed.lost |= is_endpoint || is_selected;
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
                .unwrap_or(Departure::Unknown(None));
            // Only a list that scrolled rows out is known to draw no more than
            // those in view. Elsewhere, text that goes was removed.
            let is_followed = || {
                participant.registration.path.as_ref().is_some_and(|path| {
                    participant.settled.is_some_and(|settled| {
                        lists
                            .iter()
                            .any(|list| list.may_have_dropped(path, settled, &survivors))
                    })
                })
            };
            let order = participant.document_order;
            match departure {
                Departure::Removed => return true,
                Departure::ScrolledOut { row: Some(row), .. }
                    if participant
                        .registration
                        .path
                        .as_ref()
                        .is_some_and(|path| is_adrift(path, &row, row.offset)) =>
                {
                    return true;
                }
                Departure::ScrolledOut {
                    neighbor,
                    row: Some(mut row),
                } if participant.kept.is_some() => {
                    row.leads = order < survivors[neighbor].document_order;
                    participant.scrolled_out = Some(row);
                    return false;
                }
                // The text between the rows out of view and those in view would
                // have a hole where this one was.
                Departure::Unknown(Some(_)) if !is_followed() => {}
                Departure::ScrolledOut { neighbor, .. } | Departure::Unknown(Some(neighbor)) => {
                    let beside = survivors[neighbor].document_order;
                    // A drag only comes to need a row it passed on its way
                    // from the end it holds.
                    followed.lost |= is_selected
                        || end_orders
                            .iter()
                            .any(|end| (*end < order) == (order < beside) && *end != order);
                    self.drag_lost_row.set(true);
                }
                Departure::Unknown(None) => {
                    followed.lost |= is_selected && (scrolled || is_followed());
                }
            }
            true
        });
        // The drag may still reach past the row it lost, to a header or another
        // list. Rows kept around that would then be copied with a hole.
        if self.drag_lost_row.get() {
            participants.retain(|id, participant| {
                let is_out = participant.is_scrolled_out();
                followed.lost |= is_out && (self.is_endpoint(*id) || is_selected(participant));
                !is_out
            });
        }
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
        self.drag_lost_row.set(false);
        self.participants
            .get_mut()
            .retain(|_, participant| !participant.is_scrolled_out());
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
            let is_blank = |end: &Option<SelectionEndpoint>, point, owner| {
                end.as_ref()
                    .is_some_and(|end| is_in_blank_space(end, point, owner))
            };
            let anchor_is_blank = is_blank(&self.anchor, anchor, anchor_owner);
            let cursor_is_blank = is_blank(&self.cursor, cursor, cursor_owner);
            for (owner, end, other_is_blank) in [
                (anchor_owner, &mut anchor, cursor_is_blank),
                (cursor_owner, &mut cursor, anchor_is_blank),
            ] {
                if let Some(scrolled_out) = owner.scrolled_out
                    && !other_is_blank
                {
                    let viewport = scrolled_out.viewport;
                    end.y = end.y.clamp(viewport.top(), viewport.bottom());
                }
            }
        }
        (anchor, cursor)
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
                // New rows of its own list only: those of a list beside it may
                // follow directly.
                let is_new_row = |place: usize| {
                    known[place].is_none()
                        && participants
                            .get(&painted[place])
                            .is_some_and(|row| participants[&id].is_out_of_list_of(row))
                };
                if leads {
                    while place > 0 && is_new_row(place - 1) {
                        place -= 1;
                    }
                } else {
                    while place < known.len() && is_new_row(place) {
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

/// A list with rows out of view, as the last frame left it.
struct FollowedList {
    /// The element of one of its rows, and how many it shares with the others.
    path: GlobalElementId,
    depth: usize,
    viewport: Bounds<Pixels>,
}

impl FollowedList {
    fn of(participant: &ParticipantRegistration) -> Option<Self> {
        let scrolled_out = participant.scrolled_out?;
        Some(Self {
            depth: scrolled_out.depth,
            path: participant.registration.path.clone()?,
            viewport: participant.settled?.viewport,
        })
    }

    fn is_same(&self, other: &Self) -> bool {
        self.viewport == other.viewport
            && self.depth == other.depth
            && common_ancestors(&self.path, &other.path) >= self.depth
    }

    /// Whether the text at `path`, no longer drawn, may have gone with a whole
    /// row of this list, rather than from a row still in view.
    fn may_have_dropped(
        &self,
        path: &GlobalElementId,
        settled: SettledGeometry,
        survivors: &[Survivor],
    ) -> bool {
        // What the text shares more with than the list may be its row, or a
        // group of rows. A row has its place out of view when it is dropped, so
        // text removed there from a row partly in view counts as dropped too.
        let is_in_view_beside = |row: &Survivor| {
            common_ancestors(row.path, path) > self.depth
                && !is_outside(settled.bounds + row.delta, row.viewport)
        };
        common_ancestors(&self.path, path) >= self.depth
            && is_clip_of_row(settled.viewport, self.viewport)
            && !survivors.iter().any(is_in_view_beside)
    }
}

/// How an end of the selection moved this frame.
struct EndMovement {
    path: Option<GlobalElementId>,
    delta: Point<Pixels>,
    /// Where its text shows, or left the view, and what clips it.
    place: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
}

impl EndMovement {
    /// Whether this end stands beside a list, but does not scroll with it. The
    /// text between them changes with every scroll, so there is no saying what
    /// of a row out of view is selected.
    fn is_adrift_of(
        &self,
        path: &GlobalElementId,
        scrolled_out: &ScrolledOut,
        delta: Point<Pixels>,
    ) -> bool {
        let apart = self.delta - delta;
        let list = scrolled_out.viewport;
        let is_beside = self.place.top() < list.bottom() - EDGE_TOLERANCE
            && list.top() < self.place.bottom() - EDGE_TOLERANCE;
        // The rows of one list may grow apart.
        let is_row = || {
            self.path
                .as_ref()
                .is_some_and(|own| common_ancestors(own, path) >= scrolled_out.depth)
                && is_clip_of_row(self.viewport, list)
        };
        apart.x.abs().max(apart.y.abs()) > EDGE_TOLERANCE && is_beside && !is_row()
    }
}

/// Why a participant is no longer drawn. Neighbors index the survivors.
enum Departure {
    /// The rows on both sides of it are still there.
    Removed,
    ScrolledOut {
        neighbor: usize,
        /// `None` for text that a row clips itself: nothing tells for sure
        /// which list it is in, and so where it belongs once out of view.
        row: Option<ScrolledOut>,
    },
    /// Removing the first or last rows looks like the application scrolling
    /// them out, or a layout change pushing them out.
    Unknown(Option<usize>),
}

/// Tells why the row at `path`, last painted at `bounds`, is no longer drawn.
fn departure(
    path: &GlobalElementId,
    settled: SettledGeometry,
    bounds: Bounds<Pixels>,
    scrolled: bool,
    survivors: &[Survivor],
) -> Departure {
    let rows = ListRows::beside(path, settled, 0, survivors);
    let Some(nearest) = rows.nearest(settled, false) else {
        return Departure::Unknown(None);
    };
    if scrolled {
        // Rows leave a virtual list from the outside in, on the side they
        // scroll to.
        let place = settled.bounds.origin;
        let mut sides = (false, false);
        for row in survivors {
            if row.moved() && row.before.viewport == settled.viewport {
                let gap = row.before.bounds.origin - place;
                let gap = if row.delta.y.abs() >= row.delta.x.abs() {
                    gap.y
                } else {
                    gap.x
                };
                sides.0 |= gap < -EDGE_TOLERANCE;
                sides.1 |= gap > EDGE_TOLERANCE;
            }
        }
        if sides == (true, true) {
            return Departure::Removed;
        }
        // Text that stands still while the list scrolls, as over it, tells
        // nothing about the rows.
        let Some(neighbor) = rows.nearest(settled, true) else {
            return Departure::Unknown(None);
        };
        let viewport = rows.viewport(neighbor, settled.viewport);
        if is_outside(bounds + survivors[neighbor].delta, viewport) {
            return Departure::ScrolledOut {
                neighbor,
                row: rows.share_viewport.then(|| ScrolledOut {
                    offset: survivors[neighbor].delta,
                    viewport,
                    leads: false,
                    depth: rows.depth,
                }),
            };
        }
    }
    let start = |bounds: Bounds<Pixels>| (bounds.top(), bounds.left());
    let own = start(settled.bounds);
    let starts = || {
        rows.rows
            .iter()
            .map(|row| start(survivors[*row].before.bounds))
    };
    if rows.share_viewport && starts().any(|start| start < own) && starts().any(|start| start > own)
    {
        Departure::Removed
    } else {
        Departure::Unknown(Some(nearest))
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
    let rows = ListRows::beside(path, settled, depth, survivors);
    if !rows.share_viewport {
        return None;
    }
    let row = scrolled
        .then(|| rows.nearest(settled, true))
        .flatten()
        .or_else(|| rows.nearest(settled, false))?;
    Some((survivors[row].delta, rows.viewport(row, settled.viewport)))
}

/// The survivors in the same list as a row that is no longer drawn.
struct ListRows<'a> {
    survivors: &'a [Survivor<'a>],
    rows: Vec<usize>,
    /// How many elements they share with the row.
    depth: usize,
    /// Whether they share its viewport too, and so are sure to be rows.
    share_viewport: bool,
}

impl<'a> ListRows<'a> {
    /// A list need not have an element id, so its rows are told by the clip of
    /// its viewport. A row that clips its own text reports that clip instead;
    /// then the rows are those in one column with it.
    fn beside(
        path: &GlobalElementId,
        settled: SettledGeometry,
        depth: usize,
        survivors: &'a [Survivor<'a>],
    ) -> Self {
        let related = || {
            survivors
                .iter()
                .enumerate()
                .map(|(ix, row)| (ix, row, common_ancestors(row.path, path)))
                .filter(move |(_, _, common)| *common >= depth)
        };
        let mut rows = related()
            .filter(|(_, row, _)| row.before.viewport == settled.viewport)
            .collect::<Vec<_>>();
        let share_viewport = !rows.is_empty();
        if !share_viewport {
            let own = settled.bounds;
            rows.extend(related().filter(|(_, row, _)| {
                let bounds = row.before.bounds;
                bounds.left() < own.right() && own.left() < bounds.right()
            }));
        }
        let depth = rows.iter().map(|(_, _, common)| *common).max().unwrap_or(0);
        Self {
            survivors,
            rows: rows
                .into_iter()
                .filter(|(_, _, common)| *common == depth)
                .map(|(ix, ..)| ix)
                .collect(),
            depth,
            share_viewport,
        }
    }

    /// The row nearest to where the missing one was, of those that `moved`.
    fn nearest(&self, settled: SettledGeometry, moved: bool) -> Option<usize> {
        let distance = |row: usize| {
            let gap = self.survivors[row].before.bounds.origin - settled.bounds.origin;
            f32::from(gap.x.abs() + gap.y.abs())
        };
        self.rows
            .iter()
            .copied()
            .filter(|row| !moved || self.survivors[*row].moved())
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
    }

    /// The viewport of the list, `before` until now, as `row` tells it.
    fn viewport(&self, row: usize, before: Bounds<Pixels>) -> Bounds<Pixels> {
        let row = &self.survivors[row];
        if row.before.viewport == before {
            return row.viewport;
        }
        if !row.moved() {
            return before;
        }
        self.rows
            .iter()
            .map(|row| &self.survivors[*row])
            .filter(|row| row.moved())
            .fold(row.viewport, |viewport, row| viewport.union(&row.viewport))
    }
}

/// Whether an end of the selection at `point` is in blank space, and only
/// counted to `participant`.
///
/// The finger that drags a handle is not where the end is, so that may be in
/// text the finger was not on. Out of view, an end goes with the row it is
/// counted to.
fn is_in_blank_space(
    endpoint: &SelectionEndpoint,
    point: Point<Pixels>,
    participant: &ParticipantRegistration,
) -> bool {
    let shown = || participant.bounds().intersect(&participant.viewport());
    !endpoint.inside && !participant.is_scrolled_out() && !shown().contains(&point)
}

fn common_ancestors(a: &GlobalElementId, b: &GlobalElementId) -> usize {
    a.iter().zip(b.iter()).take_while(|(a, b)| a == b).count()
}

/// Whether text clipped to `clip` may be in a list clipped to `list`: a row may
/// clip its own text to itself, but shows nothing outside of its list.
fn is_clip_of_row(clip: Bounds<Pixels>, list: Bounds<Pixels>) -> bool {
    let is_within = clip.is_empty()
        || clip.top() >= list.top() - EDGE_TOLERANCE
            && clip.bottom() <= list.bottom() + EDGE_TOLERANCE;
    clip == list
        || clip.left() < list.right()
            && list.left() < clip.right()
            && (clip.top() > list.top() || clip.bottom() < list.bottom())
            && is_within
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
