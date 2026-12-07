use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    App, Bounds, ElementId, IntoElement, ListOffset, ListState, ParentElement as _, Pixels,
    Styled as _, Window, canvas, div, prelude::FluentBuilder as _, px,
};
use gpui_base::{ReducedMotion, Transition, TransitionState};

use crate::{ActiveTheme as _, setting::SettingPage};

/// How long a revealed item stays tinted before the tint fades.
pub(super) const HIGHLIGHT_HOLD: Duration = Duration::from_millis(1500);

/// Where an item is, by the order its page, group and item were added in.
#[derive(Clone, Copy)]
pub(super) struct ItemLocation {
    pub(super) page_ix: usize,
    pub(super) group_ix: usize,
    pub(super) item_ix: usize,
}

impl ItemLocation {
    /// The first item with the given id.
    pub(super) fn find(pages: &[SettingPage], id: &ElementId) -> Option<Self> {
        pages.iter().enumerate().find_map(|(page_ix, page)| {
            page.groups
                .iter()
                .enumerate()
                .find_map(|(group_ix, group)| {
                    let item_ix = group
                        .items
                        .iter()
                        .position(|item| item.item_id() == Some(id))?;
                    Some(Self {
                        page_ix,
                        group_ix,
                        item_ix,
                    })
                })
        })
    }
}

/// An item [`SettingsState::reveal_item`](super::SettingsState::reveal_item)
/// found, from the frame its page is shown until its tint has faded.
#[derive(Clone)]
pub(super) struct RevealedItem {
    pub(super) id: ElementId,
    /// Set until the page holding the item has scrolled to its group.
    pub(super) scroll_to: Option<ItemLocation>,
    pub(super) fading: bool,
    /// Kept here rather than in the item's element state, so the tint does
    /// not start over when the list drops and rebuilds the item's group.
    pub(super) highlight: TransitionState<f32>,
}

/// What the revealed item paints: its tint and, on the frame its page
/// scrolls to its group, a probe for where it was laid out.
#[derive(Clone)]
pub(super) struct ItemMark {
    pub(super) id: ElementId,
    fading: bool,
    highlight: TransitionState<f32>,
    probe: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
}

impl ItemMark {
    pub(super) fn new(revealed: &RevealedItem, probe: Option<&RevealProbe>) -> Self {
        Self {
            id: revealed.id.clone(),
            fading: revealed.fading,
            highlight: revealed.highlight.clone(),
            probe: probe.map(|probe| probe.bounds.clone()),
        }
    }

    /// Children of the item's root, ahead of its content so the tint paints
    /// under it. The root must be `relative`.
    pub(super) fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let motion = &cx.theme().motion;
        // A fade moves nothing, so it plays under reduced motion too.
        let policy = Transition::new(motion.duration_slow)
            .easing(motion.easing_exit.clone())
            .reduced_motion(ReducedMotion::Continue);
        let target = if self.fading { 0. } else { 1. };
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
