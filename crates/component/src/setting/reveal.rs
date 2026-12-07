use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    App, Bounds, DispatchPhase, ElementId, Entity, HitboxBehavior, InteractiveElement as _,
    IntoElement, ListOffset, ListState, MouseDownEvent, ParentElement as _, Pixels, ScrollEvent,
    SharedString, Styled as _, Window, canvas, div, prelude::FluentBuilder as _, px,
};
use gpui_base::{ReducedMotion, Transition, TransitionState};

use crate::{
    ActiveTheme as _,
    live_region::LiveRegion,
    setting::{SelectIndex, SettingPage, settings::SettingsState},
};

/// The longest a revealed item stays tinted, counted from when its window is
/// active, unless the user works in the settings first.
pub(super) const HIGHLIGHT_MAX_HOLD: Duration = Duration::from_secs(10);

/// Where an item is, by the order its page, group and item were added in.
#[derive(Clone, Copy)]
pub(super) struct ItemLocation {
    pub(super) page_ix: usize,
    pub(super) group_ix: usize,
    pub(super) item_ix: usize,
}

impl ItemLocation {
    /// The item with the given id. Debug builds check that no other item has
    /// it; release builds stop at the first.
    pub(super) fn find(pages: &[SettingPage], id: &ElementId) -> Option<Self> {
        let mut locations = pages.iter().enumerate().flat_map(|(page_ix, page)| {
            page.groups
                .iter()
                .enumerate()
                .flat_map(move |(group_ix, group)| {
                    group
                        .items
                        .iter()
                        .enumerate()
                        .filter(move |(_, item)| item.item_id() == Some(id))
                        .map(move |(item_ix, _)| Self {
                            page_ix,
                            group_ix,
                            item_ix,
                        })
                })
        });
        let location = locations.next();
        debug_assert!(
            location.is_none() || locations.next().is_none(),
            "more than one setting item has the id {id:?}"
        );
        location
    }
}

/// A [`SettingsState::reveal_item`] request the settings found the item for,
/// drawn by the frame that found it and carried out after that frame.
#[derive(Clone)]
pub(super) struct PendingReveal {
    pub(super) id: ElementId,
    pub(super) location: ItemLocation,
    /// The search hides the item.
    pub(super) clear_query: bool,
    pub(super) selected_index: SelectIndex,
    /// What assistive technology announces: the item's title, or for a custom
    /// item, the title of its group or page.
    pub(super) announcement: SharedString,
    pub(super) highlight: TransitionState<f32>,
}

impl PendingReveal {
    pub(super) fn new(
        pages: &[SettingPage],
        id: ElementId,
        location: ItemLocation,
        query: &str,
        revealed: Option<&RevealedItem>,
        cx: &App,
    ) -> Self {
        let page = &pages[location.page_ix];
        let group = &page.groups[location.group_ix];
        let item = &group.items[location.item_ix];
        let announcement = item
            .title()
            .or(group.title.clone())
            .unwrap_or_else(|| page.title.clone());
        // Revealed again while it fades, the tint turns back from where it is.
        let highlight = revealed
            .filter(|revealed| revealed.id == id)
            .map(|revealed| revealed.highlight.clone())
            .unwrap_or_default();
        Self {
            clear_query: !item.is_match(query, cx),
            selected_index: SelectIndex {
                page_ix: location.page_ix,
                group_ix: group.title.is_some().then_some(location.group_ix),
            },
            id,
            location,
            announcement,
            highlight,
        }
    }
}

/// An item [`SettingsState::reveal_item`] found, from the frame after its
/// page is shown until its tint has faded.
#[derive(Clone)]
pub(super) struct RevealedItem {
    pub(super) id: ElementId,
    pub(super) announcement: SharedString,
    /// Counts reveals, so revealing the same item again is announced again.
    pub(super) generation: usize,
    pub(super) fading: bool,
    /// Kept here rather than in the item's element state, so the tint does
    /// not start over when the list drops and rebuilds the item's group.
    pub(super) highlight: TransitionState<f32>,
}

/// The revealed item, as the page on display draws it this frame.
#[derive(Clone)]
pub(super) struct ItemReveal {
    pub(super) id: ElementId,
    tinted: bool,
    highlight: TransitionState<f32>,
    /// Set on the frame that finds the item, for the page to scroll to it.
    pub(super) scroll_to: Option<ItemLocation>,
}

impl ItemReveal {
    /// The frame that finds the item draws it untinted, so the tint fades in
    /// on the next one rather than appearing at full strength.
    pub(super) fn pending(pending: &PendingReveal) -> Self {
        Self {
            id: pending.id.clone(),
            tinted: false,
            highlight: pending.highlight.clone(),
            scroll_to: Some(pending.location),
        }
    }

    pub(super) fn revealed(revealed: &RevealedItem) -> Self {
        Self {
            id: revealed.id.clone(),
            tinted: !revealed.fading,
            highlight: revealed.highlight.clone(),
            scroll_to: None,
        }
    }
}

fn fade_in(cx: &App) -> Transition {
    let motion = &cx.theme().motion;
    // A fade moves nothing, so it plays under reduced motion too.
    Transition::new(motion.duration_normal)
        .easing(motion.easing_enter.clone())
        .reduced_motion(ReducedMotion::Continue)
}

fn fade_out(cx: &App) -> Transition {
    let motion = &cx.theme().motion;
    Transition::new(motion.duration_slow)
        .easing(motion.easing_exit.clone())
        .reduced_motion(ReducedMotion::Continue)
}

/// What the revealed item paints: its tint and, on the frame its page
/// scrolls to its group, a probe for where it was laid out.
#[derive(Clone)]
pub(super) struct ItemMark {
    pub(super) id: ElementId,
    tinted: bool,
    highlight: TransitionState<f32>,
    probe: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
}

impl ItemMark {
    pub(super) fn new(reveal: &ItemReveal, probe: Option<&RevealProbe>) -> Self {
        Self {
            id: reveal.id.clone(),
            tinted: reveal.tinted,
            highlight: reveal.highlight.clone(),
            probe: probe.map(|probe| probe.bounds.clone()),
        }
    }

    /// Children of the item's root, ahead of its content so the tint paints
    /// under it. The root must be `relative`.
    pub(super) fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (target, policy) = if self.tinted {
            (1., fade_in(cx))
        } else {
            (0., fade_out(cx))
        };
        let opacity = self.highlight.sample(target, policy, window, cx).value;

        div()
            .absolute()
            .size_full()
            .child(
                // Half the gap between items on every side, so the text does
                // not touch the tint's edge.
                div()
                    .absolute()
                    .inset_neg_2()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().selection.opacity(opacity)),
            )
            .when_some(self.probe.clone(), |this, probe| {
                this.child(
                    canvas(move |bounds, _, _| probe.set(Some(bounds)), |_, _, _, _| {})
                        .size_full(),
                )
            })
    }
}

/// The revealed item's bounds, taken while its page lays out the frame it
/// scrolls to the item's group, and read by the next frame.
#[derive(Clone)]
pub(super) struct RevealProbe {
    group_visible_ix: usize,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl RevealProbe {
    pub(super) fn new(group_visible_ix: usize) -> Self {
        Self {
            group_visible_ix,
            bounds: Rc::default(),
        }
    }

    /// Where to scroll the page so the item shows, or `None` when it already
    /// does. The item is brought to the top, `inset` below the viewport's edge.
    pub(super) fn scroll_top(&self, list: &ListState, inset: Pixels) -> Option<ListOffset> {
        let item = self.bounds.get()?;
        let group = list.bounds_for_item(self.group_visible_ix)?;
        let viewport = list.viewport_bounds();
        if item.top() >= viewport.top() && item.bottom() <= viewport.bottom() {
            return None;
        }
        Some(ListOffset {
            item_ix: self.group_visible_ix,
            offset_in_item: (item.top() - group.top() - inset).max(px(0.)),
        })
    }
}

/// Ends the hold when the user presses or scrolls over the settings. Painted
/// first, so it sees the event before a scroller inside can stop it.
pub(super) fn interaction_listener(state: &Entity<SettingsState>) -> impl IntoElement {
    let state = state.clone();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event({
                let state = state.clone();
                let hitbox = hitbox.clone();
                move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && hitbox.is_hovered_at(event.position, window)
                    {
                        state.update(cx, |state, cx| state.fade_highlight(cx));
                    }
                }
            });
            window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                    state.update(cx, |state, cx| state.fade_highlight(cx));
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// Announces the revealed item to assistive technology, which keyboard focus
/// does not follow there. Draws nothing.
pub(super) fn announcement(revealed: &RevealedItem) -> impl IntoElement {
    div()
        .absolute()
        .size_0()
        .overflow_hidden()
        .debug_selector(|| "settings-reveal-announcement".into())
        .child(LiveRegion::new(
            ("settings-reveal", revealed.generation),
            revealed.announcement.clone(),
        ))
}
