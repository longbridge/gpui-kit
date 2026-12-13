use std::{rc::Rc, sync::Arc};

use gpui::{
    App, AppContext as _, Context, DragMoveEvent, ElementId, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement, Render, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_base::A11yDisabledExt as _;
use gpui_kit_assets::IconName;

use crate::{ActiveTheme as _, StyledExt as _};

use super::SortableItem;

/// Where a moved item should be placed relative to its target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortablePlacement {
    /// Before the target item.
    Before,
    /// After the target item.
    After,
}

/// A resolved reorder request reported by [`Sortable`].
///
/// The fields are private: the owning view resolves [`item`](Self::item) and
/// [`target`](Self::target) against its own collection instead of relying on
/// indices that may go stale while a callback is queued.
#[derive(Clone, Debug)]
pub struct SortableMove {
    item: ElementId,
    target: ElementId,
    placement: SortablePlacement,
    from: usize,
    to: usize,
}

impl SortableMove {
    /// Stable id of the item the user moved.
    pub fn item(&self) -> &ElementId {
        &self.item
    }

    /// Stable id of the item the moved item was dropped on.
    pub fn target(&self) -> &ElementId {
        &self.target
    }

    /// Whether the item should end up before or after [`target`](Self::target).
    pub fn placement(&self) -> SortablePlacement {
        self.placement
    }

    /// Index of the moved item in the order supplied to the [`Sortable`].
    pub fn from(&self) -> usize {
        self.from
    }

    /// Final index of the moved item if the move is applied, i.e. its index
    /// after removing it from [`from`](Self::from) and inserting it at the
    /// requested position.
    pub fn to(&self) -> usize {
        self.to
    }

    /// Resolves a move against the current order.
    ///
    /// Returns `None` when the request would not change the order, which also
    /// covers dropping an item on itself.
    pub(super) fn resolve(
        items: &[ElementId],
        from: usize,
        target: usize,
        placement: SortablePlacement,
    ) -> Option<Self> {
        if from >= items.len() || target >= items.len() || from == target {
            return None;
        }

        let to = match placement {
            SortablePlacement::Before if from < target => target - 1,
            SortablePlacement::Before => target,
            SortablePlacement::After if from < target => target,
            SortablePlacement::After => target + 1,
        };
        if to == from {
            return None;
        }

        Some(Self {
            item: items[from].clone(),
            target: items[target].clone(),
            placement,
            from,
            to,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ActiveMove {
    from: usize,
    target: usize,
    placement: SortablePlacement,
}

#[derive(Default)]
struct SortableState {
    active: Option<ActiveMove>,
}

struct SortableDrag {
    container: ElementId,
    from: usize,
    label: SharedString,
}

struct SortableDragPreview {
    label: SharedString,
}

impl Render for SortableDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.label.clone())
    }
}

/// A controlled vertical list whose rows can be reordered.
///
/// The caller owns the order. [`Sortable`] only reports the move the user
/// asked for through [`on_reorder`](Self::on_reorder); it never reorders the
/// supplied items itself. Applying the move, persisting it and notifying the
/// view remain the owner's responsibility.
///
/// ```ignore
/// Sortable::new("channel-order")
///     .items(self.items.iter().map(|(id, label)| {
///         SortableItem::new(id.clone())
///             .accessibility_label(label.clone())
///             .child(label.clone())
///     }))
///     .on_reorder(cx.listener(Self::request_reorder))
/// ```
#[derive(IntoElement)]
pub struct Sortable {
    id: ElementId,
    style: StyleRefinement,
    items: Vec<SortableItem>,
    on_reorder: Rc<dyn Fn(&SortableMove, &mut Window, &mut App) + 'static>,
    can_move: Rc<dyn Fn(&SortableMove, &App) -> bool + 'static>,
}

impl Sortable {
    /// Creates a sortable list with the given ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            style: StyleRefinement::default(),
            items: Vec::new(),
            on_reorder: Rc::new(|_, _, _| {}),
            can_move: Rc::new(|_, _| true),
        }
    }

    /// Sets the current order.
    ///
    /// Render the list again with the new order after accepting a move.
    pub fn items(mut self, items: impl IntoIterator<Item = SortableItem>) -> Self {
        self.items = items.into_iter().collect();
        self
    }

    /// Appends one item.
    pub fn item(mut self, item: SortableItem) -> Self {
        self.items.push(item);
        self
    }

    /// Called when the user requests a move.
    ///
    /// The component clears its gesture before invoking this callback, so the
    /// owner may render the list again (or ignore the request) immediately.
    pub fn on_reorder<F>(mut self, f: F) -> Self
    where
        F: Fn(&SortableMove, &mut Window, &mut App) + 'static,
    {
        self.on_reorder = Rc::new(f);
        self
    }

    /// Decides whether a move may be requested.
    ///
    /// It is consulted for pointer feedback, keyboard moves and the final
    /// commit. A disabled item's handle never starts a move.
    pub fn can_move<F>(mut self, f: F) -> Self
    where
        F: Fn(&SortableMove, &App) -> bool + 'static,
    {
        self.can_move = Rc::new(f);
        self
    }
}

impl Styled for Sortable {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Sortable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let sortable_id = self.id.clone();
        let state =
            window.use_keyed_state(sortable_id.clone(), cx, |_, _| SortableState::default());
        let item_ids: Vec<ElementId> = self.items.iter().map(|item| item.id().clone()).collect();
        let active = state.read(cx).active;
        let on_reorder = self.on_reorder;
        let can_move = self.can_move;

        let mut rows = Vec::with_capacity(self.items.len());
        for (ix, item) in self.items.into_iter().enumerate() {
            let (row_id, style, accessibility_label, children, disabled) = item.into_parts();
            let label: SharedString = accessibility_label
                .clone()
                .unwrap_or_else(|| format!("Item {}", ix + 1).into());
            let dragging = active.is_some_and(|active| active.from == ix);
            let indicator = active.and_then(|active| {
                let mv =
                    SortableMove::resolve(&item_ids, active.from, active.target, active.placement)?;
                if active.target != ix || !can_move(&mv, cx) {
                    return None;
                }
                Some(mv.placement())
            });

            let handle_id =
                ElementId::NamedChild(Arc::new(sortable_id.clone()), format!("handle-{ix}").into());
            let focus = window
                .use_keyed_state(
                    ElementId::NamedChild(Arc::new(handle_id.clone()), "focus".into()),
                    cx,
                    |_, cx| cx.focus_handle(),
                )
                .read(cx)
                .clone();
            let accent = cx.theme().accent;
            let radius = cx.theme().radius;

            let mut handle = div()
                .id(handle_id)
                .role(Role::Button)
                .aria_label(format!("Reorder {label}"))
                .flex_shrink_0()
                .h_flex()
                .items_center()
                .justify_center()
                .size(px(16.))
                .rounded(radius)
                .text_color(cx.theme().muted_foreground)
                .hover(move |this| this.bg(accent))
                .track_focus(&focus.tab_index(0).tab_stop(!disabled))
                .child(IconName::GripVertical);

            if !disabled {
                handle = handle
                    .on_drag(
                        SortableDrag {
                            container: sortable_id.clone(),
                            from: ix,
                            label: label.clone(),
                        },
                        {
                            let state = state.clone();
                            move |drag, _, _, cx| {
                                cx.stop_propagation();
                                state.update(cx, |state, cx| {
                                    state.active = Some(ActiveMove {
                                        from: drag.from,
                                        target: drag.from,
                                        placement: SortablePlacement::After,
                                    });
                                    cx.notify();
                                });
                                cx.new(|_| SortableDragPreview {
                                    label: drag.label.clone(),
                                })
                            }
                        },
                    )
                    .on_key_down(window.listener_for(&state, {
                        let items = item_ids.clone();
                        let on_reorder = on_reorder.clone();
                        let can_move = can_move.clone();
                        move |state, event: &KeyDownEvent, window, cx| {
                            let destination = match event.keystroke.key.as_str() {
                                "up" if ix > 0 => Some((ix - 1, SortablePlacement::Before)),
                                "down" if ix + 1 < items.len() => {
                                    Some((ix + 1, SortablePlacement::After))
                                }
                                "home" if ix > 0 => Some((0, SortablePlacement::Before)),
                                "end" if ix + 1 < items.len() => {
                                    Some((items.len() - 1, SortablePlacement::After))
                                }
                                _ => None,
                            };
                            let Some((target, placement)) = destination else {
                                return;
                            };

                            cx.stop_propagation();
                            state.active = None;
                            cx.notify();

                            let Some(mv) = SortableMove::resolve(&items, ix, target, placement)
                            else {
                                return;
                            };
                            if !can_move(&mv, cx) {
                                return;
                            }
                            on_reorder(&mv, window, cx);
                        }
                    }));
            }

            let handle = handle.a11y_disabled(disabled);

            let border_color = cx.theme().drag_border;
            let before = indicator == Some(SortablePlacement::Before);
            let after = indicator == Some(SortablePlacement::After);

            rows.push(
                div()
                    .id(row_id)
                    .role(Role::ListItem)
                    .aria_label(label)
                    .relative()
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(radius)
                    .when(dragging, |this| this.opacity(0.5))
                    .refine_style(&style)
                    .on_drag_move(window.listener_for(&state, {
                        let sortable_id = sortable_id.clone();
                        move |state, event: &DragMoveEvent<SortableDrag>, _, cx| {
                            let drag = event.drag(cx);
                            if drag.container != sortable_id {
                                return;
                            }

                            let middle = event.bounds.origin.y + event.bounds.size.height / 2.0;
                            let placement = if event.event.position.y < middle {
                                SortablePlacement::Before
                            } else {
                                SortablePlacement::After
                            };
                            let next = ActiveMove {
                                from: drag.from,
                                target: ix,
                                placement,
                            };
                            if state.active != Some(next) {
                                state.active = Some(next);
                                cx.notify();
                            }
                        }
                    }))
                    .child(handle)
                    .child(div().flex_1().min_w_0().children(children))
                    .when(before, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(border_color),
                        )
                    })
                    .when(after, |this| {
                        this.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(border_color),
                        )
                    }),
            );
        }

        div()
            .id(sortable_id.clone())
            .role(Role::List)
            .v_flex()
            .w_full()
            .gap_1()
            .refine_style(&self.style)
            .on_drop(window.listener_for(&state, {
                let items = item_ids;
                let on_reorder = on_reorder;
                let can_move = can_move;
                move |state, drag: &SortableDrag, window, cx| {
                    if drag.container != sortable_id {
                        return;
                    }

                    let Some(active) = state.active.take() else {
                        return;
                    };
                    cx.notify();

                    let Some(mv) =
                        SortableMove::resolve(&items, active.from, active.target, active.placement)
                    else {
                        return;
                    };
                    if !can_move(&mv, cx) {
                        return;
                    }
                    on_reorder(&mv, window, cx);
                }
            }))
            .children(rows)
    }
}
