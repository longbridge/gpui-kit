use std::{ops::Range, time::Duration};

use gpui::{
    AnyElement, App, Context, ElementId, Entity, FollowMode, Hsla, InteractiveElement as _,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement as _, Pixels, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window, div,
    linear_color_stop, linear_gradient, list, prelude::FluentBuilder as _, px, rems,
};
use gpui_base::motion::{Transition, transition};

use crate::{ActiveTheme as _, Disableable as _, IconName, StyledExt as _, button::Button};
use crate::{button::ButtonVariants as _, scroll::ScrollableElement as _};

const LIST_OVERDRAW: gpui::Pixels = px(400.);
const JUMP_BUTTON_TRANSITION: Duration = Duration::from_millis(200);
const BOTTOM_FADE_TRANSITION: Duration = Duration::from_millis(200);

/// The entity-owned scrolling state for a [`MessageScroller`].
///
/// The state owns only GPUI's virtual-list bookkeeping. Message data remains
/// with the caller and is read by the row renderer passed to
/// [`MessageScroller::new`].
pub struct MessageScrollerState {
    list_state: ListState,
    /// The entity the list's scroll handler notifies, kept so that
    /// [`Self::with_alignment`] can hand it to the list it makes.
    entity: gpui::WeakEntity<Self>,
    uniform_item_height: Option<Pixels>,
    /// The hint still has to reach the list. GPUI's list drops every height
    /// hint on its first layout, so a hint is applied once it has laid out.
    uniform_item_height_pending: bool,
    /// What a scroll last reported to observers, see
    /// [`Self::notify_if_scrolled_changed`].
    reported: std::cell::Cell<Option<ScrolledState>>,
    /// Which rows the list holds: a new number for each new state and each
    /// [`Self::reset`], so a new transcript does not carry the last one's
    /// transitions.
    generation: u64,
    /// The list has not laid out since the state was made or reset, so
    /// whether it is scrolled up is not known while it renders.
    unsettled: std::cell::Cell<bool>,
}

/// The next [`MessageScrollerState::generation`].
fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What a scroll can change of what the state reports to its observers.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ScrolledState {
    scrolled_up: bool,
    following_tail: bool,
}

impl MessageScrollerState {
    /// Create a state for `item_count` rows and enable tail following.
    ///
    /// The constructor receives the entity context so the list's scroll
    /// handler can safely defer its entity update until GPUI has released the
    /// list's internal borrow.
    pub fn new(item_count: usize, cx: &mut Context<Self>) -> Self {
        let entity = cx.weak_entity();
        Self {
            list_state: Self::list_state(item_count, ListAlignment::Top, &entity),
            entity,
            uniform_item_height: None,
            uniform_item_height_pending: false,
            reported: std::cell::Cell::new(None),
            generation: next_generation(),
            unsettled: std::cell::Cell::new(true),
        }
    }

    fn list_state(
        item_count: usize,
        alignment: ListAlignment,
        entity: &gpui::WeakEntity<Self>,
    ) -> ListState {
        let list_state = ListState::new(item_count, alignment, LIST_OVERDRAW);
        list_state.set_follow_mode(FollowMode::Tail);

        let weak_state = entity.clone();
        list_state.set_scroll_handler(move |_, _, cx| {
            let weak_state = weak_state.clone();

            cx.defer(move |cx| Self::notify_if_scrolled_changed(&weak_state, cx));
        });

        list_state
    }

    /// Notify observers after a scroll only when it changed whether the list
    /// is scrolled up or following its tail.
    ///
    /// The list already redraws the view holding it on every scroll. A
    /// notification on every scroll event would make that view count as
    /// changed, so a scroll layer (GPUI Fast) renders all its rows again each
    /// frame. Observers that need the exact position read
    /// [`Self::logical_scroll_top`] when they render.
    fn notify_if_scrolled_changed(state: &gpui::WeakEntity<Self>, cx: &mut App) {
        let Some(state) = state.upgrade() else {
            return;
        };
        let changed = {
            let state = state.read(cx);
            let now = ScrolledState {
                scrolled_up: state.is_scrolled_up(),
                following_tail: state.is_following_tail(),
            };
            state.reported.replace(Some(now)) != Some(now)
        };
        if changed {
            state.update(cx, |_, cx| cx.notify());
        }
    }

    /// Estimate every row not yet measured at `height`, so the scrollbar is
    /// sized for the whole transcript before its rows are rendered.
    ///
    /// Measured heights replace the estimate as rows render. [`Self::reset`]
    /// applies it to the new rows too, and so do [`Self::splice`],
    /// [`Self::append`] and [`Self::prepend`] when they add rows out of view,
    /// with an append to the followed tail that holds more rows than the view.
    /// Use it when rows are close to one height; `height` covers the row with
    /// its spacing.
    pub fn with_uniform_item_height(mut self, height: Pixels) -> Self {
        self.uniform_item_height = Some(height);
        self.uniform_item_height_pending = true;
        self
    }

    /// Set where a transcript shorter than the viewport sits.
    ///
    /// [`ListAlignment::Top`], the default, starts it at the top of the
    /// viewport. [`ListAlignment::Bottom`] ends it at the bottom, next to the
    /// composer, as a messaging app does. A transcript taller than the
    /// viewport scrolls and follows its tail the same with either.
    ///
    /// A bottom-aligned list keeps no row at its top while it shows its end,
    /// so there [`Self::logical_scroll_top`] reports [`Self::item_count`], a
    /// position [`Self::scroll_to_offset`] refuses. Scrolled away from the
    /// end, it reports the row at the top again.
    pub fn with_alignment(mut self, alignment: ListAlignment) -> Self {
        let item_count = self.list_state.item_count();
        self.list_state = Self::list_state(item_count, alignment, &self.entity);
        self
    }

    /// Return the current number of rows known by the virtual list.
    pub fn item_count(&self) -> usize {
        self.list_state.item_count()
    }

    /// Return whether the user has scrolled away from the latest content.
    pub fn is_scrolled_up(&self) -> bool {
        self.list_state.max_offset_for_scrollbar().y > px(0.)
            && !self.list_state.is_following_tail()
            && !self.list_state.is_scrolled_to_end().unwrap_or(false)
    }

    /// Return whether the list is actively following its tail.
    pub fn is_following_tail(&self) -> bool {
        self.list_state.is_following_tail()
    }

    /// Return the row at the top of the viewport and how far into it the list
    /// is scrolled.
    ///
    /// Wheel, trackpad, and scrollbar scrolls, [`Self::scroll_to_item`] and
    /// [`Self::scroll_to_offset`] update it at once. [`Self::scroll_to_end`]
    /// and tail following settle it when the list next lays out; right after
    /// `scroll_to_end`, `item_ix` is [`Self::item_count`] until then. A list
    /// set to [`ListAlignment::Bottom`] keeps that `item_ix` for as long as it
    /// shows its end ([`Self::with_alignment`]).
    pub fn logical_scroll_top(&self) -> ListOffset {
        self.list_state.logical_scroll_top()
    }

    /// Reset the list to `item_count` rows.
    pub fn reset(&mut self, item_count: usize, cx: &mut Context<Self>) {
        match self.uniform_item_height {
            Some(height) if !self.uniform_item_height_pending => {
                self.list_state
                    .reset_with_uniform_height(item_count, height);
            }
            _ => self.list_state.reset(item_count),
        }
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.generation = next_generation();
        self.unsettled.set(true);
        cx.notify();
    }

    /// Replace `old_range` with `count` new rows.
    ///
    /// Returns `false` when the range is outside the current list and leaves
    /// the state unchanged.
    pub fn splice(
        &mut self,
        old_range: Range<usize>,
        count: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.valid_range(&old_range) {
            return false;
        }

        let neighbor = old_range.start.checked_sub(1);
        let touches_start = old_range.start == 0;
        let hint = self.hint_for_rows_added_out_of_view(&old_range, count);
        self.list_state.splice(old_range, count);

        // GPUI puts the new rows in with no height hint, so rows added out of
        // view would count for nothing in the scrollbar until they are laid
        // out. Hand them the hint, as `reset` does.
        if let Some(height) = hint {
            let _ = self.list_state.clone().with_uniform_item_height(height);
        }

        // The default row wrapper pads every row except the last, so a row
        // whose "last" status may have flipped carries a stale measured
        // height. Remeasure the new last row and the survivor next to the
        // splice.
        if let Some(last) = self.list_state.item_count().checked_sub(1) {
            self.list_state.remeasure_items(last..last + 1);
            if let Some(neighbor) = neighbor.filter(|neighbor| *neighbor != last) {
                self.list_state.remeasure_items(neighbor..neighbor + 1);
            }
        }

        // A surviving former first row may have lost its list inset, or a
        // surviving row may have become the first after a removal.
        if touches_start {
            for index in [0, count] {
                if index < self.list_state.item_count() {
                    self.list_state.remeasure_items(index..index + 1);
                }
            }
        }

        cx.notify();
        true
    }

    /// Append `count` rows to the end of the list.
    ///
    /// Append rows that come together in one call: with a uniform item height
    /// and the tail followed, an append whose rows fit in the view gets no
    /// height hint, so many `append(1)` in one frame leave the rows that end
    /// up above the view uncounted in the scrollbar until they are laid out.
    pub fn append(&mut self, count: usize, cx: &mut Context<Self>) -> bool {
        let item_count = self.list_state.item_count();
        self.splice(item_count..item_count, count, cx)
    }

    /// Prepend `count` rows while preserving the current scroll anchor.
    pub fn prepend(&mut self, count: usize, cx: &mut Context<Self>) -> bool {
        self.splice(0..0, count, cx)
    }

    /// Mark all rows for remeasurement while preserving a proportional anchor.
    pub fn remeasure(&mut self, cx: &mut Context<Self>) {
        self.list_state.remeasure();
        cx.notify();
    }

    /// Mark rows in `range` for remeasurement while preserving an item anchor.
    ///
    /// Returns `false` when the range is outside the current list.
    pub fn remeasure_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> bool {
        if !self.valid_range(&range) {
            return false;
        }

        self.list_state.remeasure_items(range);
        cx.notify();
        true
    }

    /// Scroll to the row at `index`, if it exists.
    pub fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        self.scroll_to_offset(
            ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            },
            cx,
        )
    }

    /// Scroll to a position [`Self::logical_scroll_top`] returned, if its row exists:
    /// the row at the top of the viewport and how far into it the list is scrolled.
    ///
    /// Restores a saved reading position to the pixel, where [`Self::scroll_to_item`]
    /// puts the top of the row at the top of the viewport.
    pub fn scroll_to_offset(&mut self, offset: ListOffset, cx: &mut Context<Self>) -> bool {
        if offset.item_ix >= self.list_state.item_count() {
            return false;
        }

        self.list_state.scroll_to(offset);
        cx.notify();
        true
    }

    /// Resume tail following and scroll to the latest row.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }

    /// The hint to hand over after a splice of `old_range` by `count` rows:
    /// only when the state's hint has reached the list, the splice adds rows,
    /// and they land out of view. GPUI can only hint every row that has none,
    /// which also marks each measured row to be measured again, so a splice
    /// that replaces rows in place (a streaming message) hands over nothing,
    /// and so does a splice into a list that shows its end, as an append to
    /// the followed tail, when its rows and the rows after them fit in the
    /// view: they come into view, and are measured as they are laid out.
    fn hint_for_rows_added_out_of_view(
        &self,
        old_range: &Range<usize>,
        count: usize,
    ) -> Option<Pixels> {
        let height = self
            .uniform_item_height
            .filter(|_| !self.uniform_item_height_pending)?;
        if count <= old_range.len() {
            return None;
        }
        let item_count = self.list_state.item_count();
        // The list shows its end after the splice when it follows its tail and
        // the rows go in at the end, or when it keeps no row at its top: a
        // bottom-aligned list at its end, or any list right after
        // `scroll_to_end`. There the rows after the splice stay at the bottom
        // of the view, so the rows added end up above it only when they and
        // the rows after them do not fit in it. Each row counts at the hint,
        // not at its measured height: rows that a misestimate leaves just
        // above the view are still measured in the list's overdraw.
        let shows_end = self.list_state.is_following_tail() && old_range.start == item_count;
        if shows_end || self.list_state.logical_scroll_top().item_ix >= item_count {
            let rows = (count + (item_count - old_range.end)) as f32;
            let fits = height * rows <= self.list_state.viewport_bounds().size.height;
            return (!fits).then_some(height);
        }
        // Rows put in before the row at the view's top stay above the view, as
        // the list keeps that row in place.
        let above = old_range.end <= self.list_state.logical_scroll_top().item_ix;
        // Rows put in after a row below the view, or after a row not measured,
        // are taken as below the view: a row not measured was never laid out,
        // or a splice in this frame marked it.
        let below = old_range
            .start
            .checked_sub(1)
            .is_some_and(|before| self.list_state.item_is_below_viewport(before) != Some(false));
        (above || below).then_some(height)
    }

    /// Hand the uniform height hint to the list once it has laid out.
    ///
    /// GPUI's list clears every hint whenever its width changes, and its first
    /// layout counts as one, so a hint given earlier would be lost.
    fn apply_pending_uniform_item_height(&mut self, cx: &mut Context<Self>) {
        if !self.uniform_item_height_pending {
            return;
        }
        let Some(height) = self.uniform_item_height else {
            return;
        };
        if self.list_state.viewport_bounds().size.width <= px(0.) {
            return;
        }

        self.uniform_item_height_pending = false;
        let _ = self.list_state.clone().with_uniform_item_height(height);
        cx.notify();
    }

    fn valid_range(&self, range: &Range<usize>) -> bool {
        range.start <= range.end && range.end <= self.list_state.item_count()
    }
}

/// A virtualized message list with optional scrollbar and jump-to-latest UI.
#[derive(IntoElement)]
pub struct MessageScroller {
    id: ElementId,
    state: Entity<MessageScrollerState>,
    renderer: Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static>,
    style: StyleRefinement,
    content_style: StyleRefinement,
    list_style: StyleRefinement,
    row_style: StyleRefinement,
    jump_button_style: StyleRefinement,
    jump_button_renderer: Option<Box<dyn FnOnce(Button) -> Button>>,
    jump_button_transition: Duration,
    bottom_fade: Option<Hsla>,
    scrollbar: bool,
    jump_button: bool,
    jump_button_label: SharedString,
}

impl MessageScroller {
    /// Create a message scroller with a renderer for each row.
    pub fn new<E>(
        id: impl Into<ElementId>,
        state: Entity<MessageScrollerState>,
        renderer: impl FnMut(usize, &mut Window, &mut App) -> E + 'static,
    ) -> Self
    where
        E: IntoElement,
    {
        let mut renderer = renderer;
        Self {
            id: id.into(),
            state,
            renderer: Box::new(move |index, window, cx| {
                renderer(index, window, cx).into_any_element()
            }),
            style: StyleRefinement::default(),
            content_style: StyleRefinement::default(),
            list_style: StyleRefinement::default(),
            row_style: StyleRefinement::default(),
            jump_button_style: StyleRefinement::default(),
            jump_button_renderer: None,
            jump_button_transition: JUMP_BUTTON_TRANSITION,
            bottom_fade: None,
            scrollbar: true,
            jump_button: true,
            jump_button_label: "Jump to latest".into(),
        }
    }

    /// Enable or disable the virtual-list scrollbar.
    pub fn scrollbar(mut self, scrollbar: bool) -> Self {
        self.scrollbar = scrollbar;
        self
    }

    /// Enable or disable the built-in jump-to-latest button.
    pub fn jump_button(mut self, jump_button: bool) -> Self {
        self.jump_button = jump_button;
        self
    }

    /// Set the label used by the built-in jump-to-latest button.
    pub fn with_jump_button_label(mut self, label: impl Into<SharedString>) -> Self {
        self.jump_button_label = label.into();
        self
    }

    /// Refine the viewport that contains the list and scrollbar.
    pub fn with_content_style(mut self, style: StyleRefinement) -> Self {
        self.content_style = style;
        self
    }

    /// Refine the GPUI list element used to render rows.
    pub fn with_list_style(mut self, style: StyleRefinement) -> Self {
        self.list_style = style;
        self
    }

    /// Refine the full-width wrapper around every rendered row.
    pub fn with_row_style(mut self, style: StyleRefinement) -> Self {
        self.row_style = style;
        self
    }

    /// Refine the built-in jump-to-latest button after its defaults.
    pub fn with_jump_button_style(mut self, style: StyleRefinement) -> Self {
        self.jump_button_style = style;
        self
    }

    /// Customize the built-in jump button without replacing its scroll action.
    ///
    /// The callback receives the fully configured Button, so its variant,
    /// semantic size, icon, tooltip, or instance styling may be adjusted.
    pub fn with_jump_button_renderer(
        mut self,
        renderer: impl FnOnce(Button) -> Button + 'static,
    ) -> Self {
        self.jump_button_renderer = Some(Box::new(renderer));
        self
    }

    /// Set how long the built-in jump button takes to enter or leave.
    ///
    /// A zero duration disables its transition. Reduced-motion preferences
    /// always adopt the final state immediately.
    pub fn with_jump_button_transition(mut self, duration: Duration) -> Self {
        self.jump_button_transition = duration;
        self
    }

    /// Fade the transcript's bottom edge into `color`.
    ///
    /// A partially visible row melts into the surface behind the scroller
    /// instead of clipping mid-line. The fade shows only while the reader is
    /// away from the live edge — at the bottom nothing is clipped. Pass the
    /// color of that surface; the fade is off by default and sits under the
    /// jump button.
    pub fn with_bottom_fade(mut self, color: impl Into<Hsla>) -> Self {
        self.bottom_fade = Some(color.into());
        self
    }
}

impl Styled for MessageScroller {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MessageScroller {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let root_id = self.id.clone();
        let (list_state, scrolled_up, hint_pending, generation, unsettled) = {
            let state = self.state.read(cx);
            (
                state.list_state.clone(),
                state.is_scrolled_up(),
                state.uniform_item_height_pending,
                state.generation,
                state.unsettled.get(),
            )
        };
        if hint_pending {
            // Runs after this frame's layout, which is the list's first one.
            let state = self.state.clone();
            window.defer(cx, move |_, cx| {
                state.update(cx, |state, cx| state.apply_pending_uniform_item_height(cx));
            });
        }
        let show_jump_button = self.jump_button && scrolled_up;
        let jump_button_visibility = if self.jump_button {
            transition(
                (root_id.clone(), "jump-button-visibility"),
                if show_jump_button { 1. } else { 0. },
                Transition::new(self.jump_button_transition),
                window,
                cx,
            )
        } else {
            0.
        };
        // At the live edge nothing is clipped below, so a visible fade would
        // suggest more content than there is. A new transcript has not laid
        // out yet, so the fade waits for the rows below (see `Settled`) and
        // its transition starts with the next render, at its final state.
        let bottom_fade_visibility = if self.bottom_fade.is_some() && !unsettled {
            transition(
                (
                    root_id.clone(),
                    format!("bottom-fade-visibility-{generation}"),
                ),
                if scrolled_up { 1. } else { 0. },
                Transition::new(BOTTOM_FADE_TRANSITION),
                window,
                cx,
            )
        } else {
            0.
        };
        let tokens = cx.theme().semantic_tokens();
        let row_style = self.row_style;
        let jump_button_style = self.jump_button_style;
        let jump_button_renderer = self.jump_button_renderer;
        let mut renderer = self.renderer;

        // GPUI's `list` lays rows out at the full list width and offsets them
        // only by vertical padding, so the horizontal component of the list
        // style must be carried by every row wrapper instead.
        //
        // The vertical padding rides on the rows as well. A list measures its
        // scroll extent from its items alone, so a list that carries padding
        // of its own reports a scroll range that stops short of its end: the
        // scrollbar thumb can never reach the last row, the tail never
        // resumes, and the list never reports itself as scrolled to the end.
        // Padding on the rows is part of the content, so the extent covers
        // it.
        let mut list_style = self.list_style;
        let row_inset_left = list_style.padding.left.take();
        let row_inset_right = list_style.padding.right.take();
        let row_inset_top = list_style.padding.top.take();
        let row_inset_bottom = list_style.padding.bottom.take();

        // Read the count outside the row closure: the list holds a mutable
        // borrow of its state while rendering rows, so the closure must not
        // borrow it again. The count is stable within one render pass.
        let item_count = list_state.item_count();
        let list = list(list_state.clone(), move |index, window, cx| {
            div()
                .w_full()
                .when(index == 0, |this| match row_inset_top {
                    Some(top) => this.pt(top),
                    None => this.pt_2(),
                })
                .when(index + 1 == item_count, |this| match row_inset_bottom {
                    Some(bottom) => this.pb(bottom),
                    None => this.pb_2(),
                })
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px_3()
                        .when(index + 1 < item_count, |this| this.pb_8())
                        .when_some(row_inset_left, |this, left| this.pl(left))
                        .when_some(row_inset_right, |this, right| this.pr(right))
                        .refine_style(&row_style)
                        .child(renderer(index, window, cx)),
                )
                .into_any_element()
        })
        .size_full()
        .min_h_0()
        .refine_style(&list_style);

        let viewport = div()
            .id((root_id.clone(), "viewport"))
            // Announce appended rows as a log region, like shadcn's
            // `role="log"` transcript content.
            .role(Role::Log)
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(
                // The bounce scrolls the list itself, past the list's own
                // scroll handler; tell the state, as that handler would.
                gpui_base::ScrollBounce::new((root_id.clone(), "bounce"), &list_state, list)
                    .on_scroll({
                        let state = self.state.downgrade();
                        move |_, cx| MessageScrollerState::notify_if_scrolled_changed(&state, cx)
                    }),
            )
            // The fade sits above the rows but below the scrollbar and the
            // jump button, so neither control is washed out by it.
            .when_some(
                self.bottom_fade
                    .filter(|_| unsettled || bottom_fade_visibility > 0.),
                |this, color| {
                    let fade = div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(rems(3.))
                        .debug_selector(|| "message-scroller-bottom-fade".into())
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(color.opacity(0.), 0.),
                            linear_color_stop(color, 1.),
                        ));
                    if unsettled {
                        this.child(Settled {
                            state: self.state.clone(),
                            fade: fade.into_any_element(),
                        })
                    } else {
                        this.child(fade.opacity(bottom_fade_visibility))
                    }
                },
            )
            .when(self.scrollbar, |this| this.vertical_scrollbar(&list_state))
            .refine_style(&self.content_style);

        div()
            .id(root_id.clone())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(viewport)
            .when(self.jump_button && jump_button_visibility > 0., |this| {
                let state = self.state.clone();

                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(rems(0.5 + jump_button_visibility * 0.5))
                        .flex()
                        .justify_center()
                        .opacity(jump_button_visibility)
                        .child(
                            // No explicit width or height: Button sizes an
                            // icon-only button as a square on its own, and a
                            // renderer that adds a label or another semantic
                            // size must be able to change the layout.
                            Button::new((root_id, "jump-to-latest"))
                                .secondary()
                                .icon(IconName::ArrowDown)
                                .tooltip(self.jump_button_label)
                                .rounded(cx.theme().radius_full())
                                .border_1()
                                .border_color(tokens.colors.border)
                                .bg(tokens.colors.background)
                                .text_color(tokens.colors.foreground)
                                .refine_style(&jump_button_style)
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |state, cx| state.scroll_to_end(cx));
                                })
                                .when_some(jump_button_renderer, |button, renderer| {
                                    renderer(button)
                                })
                                .when(!show_jump_button, |button| button.disabled(true)),
                        ),
                )
            })
            .refine_style(&self.style)
    }
}

/// A new transcript's bottom fade, which waits for the rows before it to lay
/// out: it marks the state settled and paints the fade, at full strength,
/// only if the list turned out scrolled up. The fade takes no room, so it is
/// always laid out.
struct Settled {
    state: Entity<MessageScrollerState>,
    fade: AnyElement,
}

impl gpui::Element for Settled {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        (self.fade.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let state = self.state.read(cx);
        state.unsettled.set(false);
        let visible = state.is_scrolled_up();
        if visible {
            self.fade.prepaint(window, cx);
        }
        visible
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut (),
        visible: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *visible {
            self.fade.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sizable as _;
    use gpui::AppContext as _;

    #[gpui::test]
    fn test_message_scroller_state_builder(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|cx| MessageScrollerState::new(3, cx));

        cx.update(|cx| {
            assert_eq!(state.read(cx).item_count(), 3);
            assert!(!state.read(cx).is_scrolled_up());
            assert!(state.read(cx).is_following_tail());

            state.update(cx, |state, cx| {
                assert!(!state.scroll_to_item(3, cx));
                assert!(state.append(2, cx));
                assert_eq!(state.item_count(), 5);
                assert!(state.prepend(1, cx));
                assert_eq!(state.item_count(), 6);
                assert!(!state.splice(5..7, 0, cx));
                assert!(state.remeasure_items(0..6, cx));
                assert!(!state.remeasure_items(6..7, cx));
                assert!(state.scroll_to_item(2, cx));
                assert!(!state.is_scrolled_up());
                assert!(!state.is_following_tail());
                state.scroll_to_end(cx);
                assert!(state.is_following_tail());
                state.reset(2, cx);
                assert_eq!(state.item_count(), 2);
                assert!(state.is_following_tail());
            });
        });
    }

    struct ScrollerHarness {
        state: Entity<MessageScrollerState>,
    }

    impl gpui::Render for ScrollerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(400.)).child(
                MessageScroller::new("messages", self.state.clone(), |_, _, _| div().h(px(40.)))
                    .scrollbar(false)
                    .jump_button(false),
            )
        }
    }

    #[gpui::test]
    fn test_logical_scroll_top_reports_the_row_at_the_top(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state = cx.new(|cx| MessageScrollerState::new(30, cx));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| state.read(cx).logical_scroll_top())
        };
        draw(cx);

        // Following the tail, layout settles on the row the tail starts on.
        let tail = top(cx);
        assert!(
            tail.item_ix > 0 && tail.item_ix < 30,
            "the row at the top while following the tail: {tail:?}"
        );

        cx.update(|_, cx| state.update(cx, |state, cx| state.scroll_to_item(10, cx)));
        draw(cx);
        assert_eq!(top(cx).item_ix, 10);

        // A wheel scroll by one row: its 40px and the 32px gap after it.
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(200.), px(200.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-72.))),
            ..Default::default()
        });
        let after_wheel = top(cx);
        assert_eq!(
            (after_wheel.item_ix, after_wheel.offset_in_item),
            (11, px(0.))
        );
    }

    #[gpui::test]
    fn test_scroll_to_offset_restores_a_saved_position(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state = cx.new(|cx| MessageScrollerState::new(30, cx));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        draw(cx);

        let saved = ListOffset {
            item_ix: 10,
            offset_in_item: px(17.),
        };
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                let past_the_end = ListOffset {
                    item_ix: 30,
                    offset_in_item: px(0.),
                };
                assert!(!state.scroll_to_offset(past_the_end, cx));

                // As an application does when a person comes back to a chat.
                state.reset(30, cx);
                assert!(state.scroll_to_offset(saved, cx));
                assert!(!state.is_following_tail());
            })
        });
        draw(cx);
        let top = cx.update(|_, cx| state.read(cx).logical_scroll_top());
        assert_eq!((top.item_ix, top.offset_in_item), (10, px(17.)));
    }

    /// A view whose rows record where they are painted: at the end of a
    /// bottom-aligned list, the list's `bounds_for_item` knows no row.
    struct PaintedRowsHarness {
        state: Entity<MessageScrollerState>,
        painted: std::rc::Rc<std::cell::RefCell<Vec<(usize, gpui::Bounds<Pixels>)>>>,
    }

    impl gpui::Render for PaintedRowsHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let painted = self.painted.clone();
            div().size(px(400.)).child(
                MessageScroller::new("messages", self.state.clone(), move |index, _, _| {
                    let painted = painted.clone();
                    div().h(px(40.)).child(
                        gpui::canvas(
                            move |bounds, _, _| painted.borrow_mut().push((index, bounds)),
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    )
                })
                .scrollbar(false)
                .jump_button(false),
            )
        }
    }

    /// The bottom of the last row, from the top of the viewport, once a list
    /// of `rows` rows with `alignment` is drawn at its followed tail.
    fn transcript_end(
        rows: usize,
        alignment: ListAlignment,
        cx: &mut gpui::TestAppContext,
    ) -> Pixels {
        let state = cx.new(|cx| MessageScrollerState::new(rows, cx).with_alignment(alignment));
        let painted = std::rc::Rc::<std::cell::RefCell<Vec<_>>>::default();
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            let painted = painted.clone();
            move |_, _| PaintedRowsHarness { state, painted }
        });
        cx.run_until_parked();
        painted.borrow_mut().clear();
        // Refresh first: GPUI Fast reuses a clean frame without prepainting
        // its rows again, which would leave `painted` empty.
        cx.update(|window, cx| {
            window.refresh();
            _ = window.draw(cx);
        });
        let viewport = cx.update(|_, cx| state.read(cx).list_state.viewport_bounds());
        let end = painted
            .borrow()
            .iter()
            .rfind(|(index, _)| index + 1 == rows)
            .map(|(_, bounds)| bounds.bottom());
        end.expect("the last row is painted") - viewport.top()
    }

    /// A transcript shorter than the viewport ends where a long one ends at
    /// its tail once the list is bottom-aligned, and starts at the top by
    /// default.
    #[gpui::test]
    fn a_bottom_aligned_short_transcript_ends_at_the_bottom(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let long = transcript_end(30, ListAlignment::Top, cx);
        assert_eq!(transcript_end(30, ListAlignment::Bottom, cx), long);
        assert_eq!(transcript_end(2, ListAlignment::Bottom, cx), long);

        let short = transcript_end(2, ListAlignment::Top, cx);
        assert!(
            short < long - px(200.),
            "a short transcript starts at the top by default, and ends at {short:?}"
        );
    }

    /// At its end a bottom-aligned list keeps no row at its top, so
    /// `logical_scroll_top` reports the row count there, and the row at the
    /// top once the reader scrolls away.
    #[gpui::test]
    fn a_bottom_aligned_list_reports_its_end_as_the_row_count(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state =
            cx.new(|cx| MessageScrollerState::new(30, cx).with_alignment(ListAlignment::Bottom));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| state.read(cx).logical_scroll_top())
        };
        let wheel = |cx: &mut gpui::VisualTestContext, y: f32| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(200.), px(200.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(y))),
                ..Default::default()
            });
        };
        draw(cx);

        let end = top(cx);
        assert_eq!((end.item_ix, end.offset_in_item), (30, px(0.)));
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                assert!(state.is_following_tail());
                assert!(!state.is_scrolled_up());
                assert!(!state.scroll_to_offset(end, cx));
            })
        });

        // A wheel scroll up by one row: its 40px and the 32px gap after it.
        wheel(cx, 72.);
        let away = top(cx);
        assert!(away.item_ix < 30, "the row at the top once away: {away:?}");
        cx.update(|_, cx| assert!(state.read(cx).is_scrolled_up()));

        wheel(cx, -10_000.);
        draw(cx);
        assert_eq!(top(cx).item_ix, 30);
        cx.update(|_, cx| assert!(state.read(cx).is_following_tail()));
    }

    /// A scrollbar drag to the bottom of the track must reach the end of the
    /// content: the thumb's range is the list's scroll extent, and an extent
    /// that stops short of the end leaves the reader above the last row,
    /// with the tail-follow off and the jump button showing.
    /// GPUI's list drops height hints on its first layout, so the state
    /// hands its hint over after that layout. Without it, the scroll range
    /// covers only the rows rendered so far.
    #[gpui::test]
    fn a_uniform_item_height_sizes_rows_not_yet_rendered(cx: &mut gpui::TestAppContext) {
        const ROWS: usize = 1000;
        const ROW_HEIGHT: f32 = 72.;
        cx.update(crate::init);
        let hinted = cx
            .new(|cx| MessageScrollerState::new(ROWS, cx).with_uniform_item_height(px(ROW_HEIGHT)));
        let plain = cx.new(|cx| MessageScrollerState::new(ROWS, cx));
        let max_offset = |state: Entity<MessageScrollerState>, cx: &mut gpui::TestAppContext| {
            let (_, cx) = cx.add_window_view({
                let state = state.clone();
                move |_, _| ScrollerHarness { state }
            });
            for _ in 0..2 {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    _ = window.draw(cx);
                });
            }
            cx.update(|_, cx| state.read(cx).list_state.max_offset_for_scrollbar().y)
        };

        let hinted_offset = max_offset(hinted.clone(), cx);
        let plain_offset = max_offset(plain, cx);
        assert!(
            hinted_offset > px(ROW_HEIGHT * (ROWS as f32 - 20.)),
            "every row should count toward the scroll range, got {hinted_offset:?}"
        );
        assert!(
            plain_offset < hinted_offset,
            "without a hint only rendered rows count, got {plain_offset:?}"
        );

        cx.update(|cx| {
            hinted.update(cx, |state, cx| state.reset(ROWS, cx));
            let max = hinted.read(cx).list_state.max_offset_for_scrollbar().y;
            assert!(
                max > px(ROW_HEIGHT * (ROWS as f32 - 20.)),
                "a reset should keep the hint for the new rows, got {max:?}"
            );
        });
    }

    /// A state with a uniform item height hint, in a window, drawn until the
    /// hint has reached the list.
    fn hinted(
        rows: usize,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<MessageScrollerState>, &mut gpui::VisualTestContext) {
        hinted_with(rows, ListAlignment::Top, cx)
    }

    /// [`hinted`], with `alignment`.
    fn hinted_with(
        rows: usize,
        alignment: ListAlignment,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<MessageScrollerState>, &mut gpui::VisualTestContext) {
        cx.update(crate::init);
        let state = cx.new(|cx| {
            MessageScrollerState::new(rows, cx)
                .with_uniform_item_height(px(40.))
                .with_alignment(alignment)
        });
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        for _ in 0..2 {
            draw(cx);
        }
        cx.update(|_, cx| assert!(!state.read(cx).uniform_item_height_pending));
        (state, cx)
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn max_offset(
        state: &Entity<MessageScrollerState>,
        cx: &mut gpui::VisualTestContext,
    ) -> Pixels {
        cx.update(|_, cx| state.read(cx).list_state.max_offset_for_scrollbar().y)
    }

    /// Rows put in by `prepend`, `append` or `splice` count toward the scroll
    /// range before they are laid out, as the rows of `reset` do.
    #[gpui::test]
    fn rows_put_in_take_the_uniform_item_height(cx: &mut gpui::TestAppContext) {
        const ROWS: usize = 500;
        let (state, cx) = hinted(100, cx);

        let before = max_offset(&state, cx);
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.prepend(ROWS, cx))));
        draw(cx);
        let after = max_offset(&state, cx);
        assert!(
            after - before > px(40. * (ROWS as f32 - 20.)),
            "rows prepended above the view should count, got {before:?} then {after:?}"
        );
        // With a height for every row, the list can tell it is at its end.
        cx.update(|_, cx| {
            assert_eq!(state.read(cx).list_state.is_scrolled_to_end(), Some(true));
        });

        // Away from the tail, rows appended below the view are not laid out.
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.scroll_to_item(0, cx))));
        draw(cx);
        let before = max_offset(&state, cx);
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.append(ROWS, cx))));
        draw(cx);
        let after = max_offset(&state, cx);
        assert!(
            after - before > px(40. * (ROWS as f32 - 20.)),
            "rows appended below the view should count, got {before:?} then {after:?}"
        );

        // Below the view, next to rows that were never laid out.
        let before = max_offset(&state, cx);
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.splice(50..50, ROWS, cx))));
        draw(cx);
        let after = max_offset(&state, cx);
        assert!(
            after - before > px(40. * (ROWS as f32 - 20.)),
            "rows put in below the view should count, got {before:?} then {after:?}"
        );

        // At the followed tail, more rows than the view holds: those that end
        // up above the view count too.
        cx.update(|_, cx| state.update(cx, |state, cx| state.scroll_to_end(cx)));
        draw(cx);
        let before = max_offset(&state, cx);
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.append(ROWS, cx))));
        draw(cx);
        let after = max_offset(&state, cx);
        assert!(
            after - before > px(40. * (ROWS as f32 - 20.)),
            "rows appended past the followed tail should count, got {before:?} then {after:?}"
        );
    }

    /// A splice that replaces rows in place, or that appends to the tail that
    /// is followed, hands over no hint. Where the view's top row stays put,
    /// the rows in view are seen to stay measured, read in the same update as
    /// the splice, before any draw. An append to the followed tail moves that
    /// row to the end until the next layout, so there the decision itself is
    /// checked.
    #[gpui::test]
    fn a_splice_in_place_or_at_the_followed_tail_hands_over_no_hint(cx: &mut gpui::TestAppContext) {
        let (state, cx) = hinted(100, cx);
        let update = |cx: &mut gpui::VisualTestContext,
                      f: &dyn Fn(&mut MessageScrollerState, &mut Context<MessageScrollerState>)| {
            cx.update(|_, cx| state.update(cx, |state, cx| f(state, cx)));
        };
        // Replace the last row, and see that `row`, a row in view that `splice`
        // itself does not mark for measuring, is still measured.
        let replace_last = |state: &mut MessageScrollerState,
                            cx: &mut Context<MessageScrollerState>,
                            row: usize,
                            case: &str| {
            assert!(
                state.list_state.bounds_for_item(row).is_some(),
                "{case}: before"
            );
            let n = state.item_count();
            assert!(state.splice(n - 1..n, 1, cx));
            assert!(state.list_state.bounds_for_item(row).is_some(), "{case}");
        };
        let append = |state: &mut MessageScrollerState,
                      cx: &mut Context<MessageScrollerState>,
                      case: &str| {
            let n = state.item_count();
            assert_eq!(
                state.hint_for_rows_added_out_of_view(&(n..n), 1),
                None,
                "{case}"
            );
            assert!(state.append(1, cx));
        };

        // A streaming message at the tail, replaced on each token.
        update(cx, &|state, cx| {
            let row = state.item_count() - 5;
            replace_last(state, cx, row, "an in-place splice at the tail");
        });
        draw(cx);

        // Two messages appended in one frame while the tail is followed.
        update(cx, &|state, cx| {
            append(state, cx, "a first append to the followed tail");
            append(state, cx, "a second append in the same frame");
        });
        draw(cx);

        // The streaming message while the reader is scrolled up.
        update(cx, &|state, cx| assert!(state.scroll_to_item(10, cx)));
        draw(cx);
        update(cx, &|state, cx| {
            replace_last(state, cx, 11, "an in-place splice below the view")
        });
        draw(cx);

        // A message appended right after `scroll_to_end`, before a layout.
        update(cx, &|state, cx| {
            state.scroll_to_end(cx);
            append(state, cx, "an append right after scroll_to_end");
        });
    }

    /// At its end a bottom-aligned list keeps no row at its top, so the rows
    /// after a splice stay at the bottom of the view. A row put in where it
    /// and the rows after them fit in the view lands in view and hands over
    /// no hint, while a row put in further up, or a page of earlier rows,
    /// ends up above the view and still counts toward the scroll range: in a
    /// transcript longer than the view and in one shorter than it.
    #[gpui::test]
    fn a_splice_at_the_end_of_a_bottom_aligned_list_hints_only_rows_above_the_view(
        cx: &mut gpui::TestAppContext,
    ) {
        const ROWS: usize = 500;
        for rows in [100, 2] {
            let (state, cx) = hinted_with(rows, ListAlignment::Bottom, cx);
            // Three rows above the end, or at the start of a shorter list:
            // the row put in and the rows after it take at most 160px at the
            // hint, in a 400px view.
            let in_view = rows.saturating_sub(3);
            cx.update(|_, cx| {
                let state = state.read(cx);
                assert_eq!(
                    state.logical_scroll_top().item_ix,
                    rows,
                    "{rows} rows: at the end"
                );
                assert!(state.is_following_tail(), "{rows} rows");
                assert_eq!(
                    state.hint_for_rows_added_out_of_view(&(in_view..in_view), 1),
                    None,
                    "{rows} rows: a row put in in view"
                );
                if let Some(above) = rows.checked_sub(50) {
                    assert_eq!(
                        state.hint_for_rows_added_out_of_view(&(above..above), 1),
                        Some(px(40.)),
                        "{rows} rows: a row put in above the view"
                    );
                }
            });
            if rows > 10 {
                // The state hands the row put in no hint. GPUI Fast gives it the
                // list's uniform height, so the list knows at once that it is
                // still at its end; the default backend leaves it with no
                // height until it is laid out, so the list cannot yet tell.
                let at_end = cfg!(feature = "gpui-fast").then_some(true);
                cx.update(|_, cx| {
                    state.update(cx, |state, cx| {
                        assert!(state.splice(in_view..in_view, 1, cx));
                        assert_eq!(state.list_state.is_scrolled_to_end(), at_end);
                    })
                });
                draw(cx);
            }

            let before = max_offset(&state, cx);
            cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.prepend(ROWS, cx))));
            draw(cx);
            let after = max_offset(&state, cx);
            assert!(
                after - before > px(40. * (ROWS as f32 - 20.)),
                "{rows} rows: rows prepended above the view should count, got {before:?} then {after:?}"
            );
        }
    }

    /// The hint for rows put in leaves the reader on the row he reads, and
    /// the tail followed.
    #[gpui::test]
    fn a_hinted_splice_keeps_the_reader_in_place(cx: &mut gpui::TestAppContext) {
        let (state, cx) = hinted(100, cx);

        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.scroll_to_item(50, cx))));
        draw(cx);
        let top = cx.update(|_, cx| state.read(cx).logical_scroll_top());
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.prepend(200, cx))));
        draw(cx);
        let moved = cx.update(|_, cx| state.read(cx).logical_scroll_top());
        assert_eq!(
            (moved.item_ix, moved.offset_in_item),
            (top.item_ix + 200, top.offset_in_item)
        );

        cx.update(|_, cx| state.update(cx, |state, cx| state.scroll_to_end(cx)));
        draw(cx);
        cx.update(|_, cx| state.update(cx, |state, cx| assert!(state.append(1, cx))));
        draw(cx);
        cx.update(|_, cx| {
            let state = state.read(cx);
            assert!(state.is_following_tail());
            assert!(!state.is_scrolled_up());
        });
    }

    #[gpui::test]
    fn the_scrollbar_drag_range_reaches_the_end_of_the_content(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state = cx.new(|cx| MessageScrollerState::new(10, cx));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        draw(cx);

        // Drag the thumb to the bottom of the track: the scrollbar maps that
        // to the largest offset it reports for the list.
        cx.update(|_, cx| {
            let list_state = state.read(cx).list_state.clone();
            list_state.scrollbar_drag_started();
            let max = list_state.max_offset_for_scrollbar().y;
            list_state.set_offset_from_scrollbar(gpui::point(px(0.), -max));
            list_state.scrollbar_drag_ended();
        });

        cx.update(|_, cx| {
            let list_state = state.read(cx).list_state.clone();
            assert_eq!(
                list_state.is_scrolled_to_end(),
                Some(true),
                "the drag must land on the end of the content"
            );
            assert!(
                list_state.is_following_tail(),
                "the drag to the end must resume the tail"
            );
            assert!(
                !state.read(cx).is_scrolled_up(),
                "the jump-to-latest button must hide at the end of the content"
            );
        });
    }

    struct PaddedScrollerHarness {
        state: Entity<MessageScrollerState>,
        list_style: StyleRefinement,
    }

    impl gpui::Render for PaddedScrollerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(400.)).child(
                MessageScroller::new("messages", self.state.clone(), |_, _, _| div().h(px(40.)))
                    .scrollbar(false)
                    .jump_button(false)
                    .with_list_style(self.list_style.clone())
                    .with_row_style(StyleRefinement::default().pt(px(6.)).pb(px(6.))),
            )
        }
    }

    /// A custom list padding must ride on the first and the last row, the
    /// way the list's own padding does. Carried by every row it would give
    /// every message the list's padding instead of giving it to the list.
    #[gpui::test]
    fn a_custom_list_padding_rides_on_the_first_and_the_last_row(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);

        let first = cx.new(|cx| MessageScrollerState::new(10, cx));
        let second = cx.new(|cx| MessageScrollerState::new(10, cx));
        let third = cx.new(|cx| MessageScrollerState::new(10, cx));

        let extent = |cx: &mut gpui::TestAppContext,
                      state: Entity<MessageScrollerState>,
                      list_style: StyleRefinement| {
            let (_, context) = cx.add_window_view({
                let state = state.clone();
                move |_, _| PaddedScrollerHarness { state, list_style }
            });
            context.run_until_parked();
            context.update(|window, cx| {
                _ = window.draw(cx);
                state.read(cx).list_state.max_offset_for_scrollbar().y
            })
        };

        let first_extent = extent(
            cx,
            first,
            StyleRefinement::default().pt(px(20.)).pb(px(40.)),
        );
        let second_extent = extent(
            cx,
            second,
            StyleRefinement::default().pt(px(20.)).pb(px(20.)),
        );
        let third_extent = extent(
            cx,
            third,
            StyleRefinement::default().pt(px(40.)).pb(px(20.)),
        );

        // The bottom inset rides on the last row only, so the content grows
        // by the difference between the two bottom insets, not once per row.
        assert_eq!(
            first_extent - second_extent,
            px(20.),
            "the bottom inset must ride on the last row only"
        );
        // The top inset rides on the first row only.
        assert_eq!(
            third_extent - second_extent,
            px(20.),
            "the top inset must ride on the first row only"
        );
    }

    #[gpui::test]
    fn test_message_scroller_builder(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|cx| MessageScrollerState::new(0, cx));
        let scroller = MessageScroller::new("message-scroller", state, |_, _, _| div())
            .scrollbar(false)
            .jump_button(false)
            .with_jump_button_label("Latest")
            .with_content_style(StyleRefinement::default())
            .with_list_style(StyleRefinement::default())
            .with_row_style(StyleRefinement::default())
            .with_jump_button_style(StyleRefinement::default())
            .with_jump_button_renderer(|button| button.large())
            .with_jump_button_transition(Duration::from_millis(300))
            .with_bottom_fade(gpui::white());

        assert!(!scroller.scrollbar);
        assert!(!scroller.jump_button);
        assert_eq!(scroller.jump_button_label, "Latest");
        assert!(scroller.jump_button_renderer.is_some());
        assert_eq!(scroller.jump_button_transition, Duration::from_millis(300));
        assert_eq!(scroller.bottom_fade, Some(gpui::white()));
    }

    struct FadeHarness {
        state: Entity<MessageScrollerState>,
    }

    impl gpui::Render for FadeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size(px(400.)).child(
                MessageScroller::new("messages", self.state.clone(), |_, _, _| div().h(px(40.)))
                    .scrollbar(false)
                    .jump_button(false)
                    .with_bottom_fade(gpui::white()),
            )
        }
    }

    /// A state for 300 rows, opened at row `at` or, with `None`, at its end.
    fn opened_at(at: Option<usize>, cx: &mut App) -> Entity<MessageScrollerState> {
        cx.new(|cx| {
            let mut state = MessageScrollerState::new(300, cx);
            if let Some(row) = at {
                state.scroll_to_item(row, cx);
            }
            state
        })
    }

    fn fade_shown(cx: &mut gpui::VisualTestContext) -> bool {
        cx.debug_bounds("message-scroller-bottom-fade").is_some()
    }

    fn draw_once(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// A transcript opened away from its end has its bottom fade in the
    /// first frame, rather than fading it in once it has laid out; one at
    /// its end has none.
    #[gpui::test]
    fn a_new_transcript_shows_its_bottom_fade_from_the_first_frame(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| opened_at(Some(100), cx));
        let (view, cx) = cx.add_window_view(move |_, _| FadeHarness { state });
        draw_once(cx);
        assert!(fade_shown(cx), "the fade shows in the first frame");
        draw_once(cx);
        assert!(fade_shown(cx));

        // Another transcript in the same scroller, at its end: no fade.
        let state = cx.update(|_, cx| opened_at(None, cx));
        view.update(cx, |view, cx| {
            view.state = state;
            cx.notify();
        });
        draw_once(cx);
        assert!(!fade_shown(cx), "no fade at the end");

        // And one away from its end again: the fade is there at once,
        // although the last transcript had none.
        let state = cx.update(|_, cx| opened_at(Some(100), cx));
        view.update(cx, |view, cx| {
            view.state = state;
            cx.notify();
        });
        draw_once(cx);
        assert!(fade_shown(cx), "the fade shows in the first frame");
    }

    /// Once laid out, the fade follows the reader as before: it goes when
    /// they return to the end.
    #[gpui::test]
    fn the_bottom_fade_goes_at_the_end(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let state = cx.update(|cx| opened_at(Some(100), cx));
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| FadeHarness { state }
        });
        draw_once(cx);
        draw_once(cx);
        assert!(fade_shown(cx));
        state.update(cx, |state, cx| state.scroll_to_end(cx));
        for _ in 0..30 {
            cx.run_until_parked();
            draw_once(cx);
            cx.executor().advance_clock(Duration::from_millis(20));
        }
        assert!(!fade_shown(cx));
    }

    /// A wheel scroll notifies the state's observers only when it changes
    /// whether the list is scrolled up or following its tail, not once per
    /// scroll event: the list already redraws its holder on every scroll.
    #[gpui::test]
    fn scrolling_notifies_observers_only_when_the_scrolled_state_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::init);
        let state = cx.new(|cx| MessageScrollerState::new(300, cx));
        let notified = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let _observer = cx.update({
            let notified = notified.clone();
            let state = state.clone();
            move |cx| cx.observe(&state, move |_, _| notified.set(notified.get() + 1))
        });
        let (_, cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| ScrollerHarness { state }
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                _ = window.draw(cx);
            });
        };
        draw(cx);
        cx.update(|_, cx| assert!(state.read(cx).is_following_tail()));
        let before = notified.get();

        for _ in 0..20 {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(200.), px(200.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(30.))),
                ..Default::default()
            });
            draw(cx);
        }
        cx.update(|_, cx| assert!(state.read(cx).is_scrolled_up()));
        let during = notified.get() - before;
        assert!(
            (1..=2).contains(&during),
            "20 wheel steps away from the tail notified {during} times"
        );
    }
}
