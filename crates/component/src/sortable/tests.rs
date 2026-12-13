use std::{cell::RefCell, rc::Rc};

use gpui::{
    Context, ElementId, IntoElement, KeyDownEvent, Keystroke, ParentElement as _, Render, Window,
};

use super::{Sortable, SortableItem, SortableMove, SortablePlacement};

fn items() -> Vec<ElementId> {
    ["a", "b", "c", "d"]
        .into_iter()
        .map(ElementId::from)
        .collect()
}

fn resolve(from: usize, target: usize, placement: SortablePlacement) -> Option<(usize, usize)> {
    SortableMove::resolve(&items(), from, target, placement).map(|mv| (mv.from(), mv.to()))
}

#[test]
fn move_up() {
    assert_eq!(resolve(2, 1, SortablePlacement::Before), Some((2, 1)));
}

#[test]
fn move_down() {
    assert_eq!(resolve(1, 2, SortablePlacement::After), Some((1, 2)));
}

#[test]
fn move_to_first() {
    assert_eq!(resolve(3, 0, SortablePlacement::Before), Some((3, 0)));
}

#[test]
fn move_to_last() {
    assert_eq!(resolve(0, 3, SortablePlacement::After), Some((0, 3)));
}

#[test]
fn no_op_at_edges() {
    // Already directly above / below the target.
    assert_eq!(resolve(1, 2, SortablePlacement::Before), None);
    assert_eq!(resolve(1, 0, SortablePlacement::After), None);
    // Dropped on itself.
    assert_eq!(resolve(2, 2, SortablePlacement::Before), None);
    assert_eq!(resolve(0, 0, SortablePlacement::After), None);
}

#[test]
fn callback_receives_resolved_from_and_to() {
    let mut received = None;
    let mut on_reorder = |mv: &SortableMove| received = Some((mv.from(), mv.to()));

    if let Some(mv) = SortableMove::resolve(&items(), 0, 2, SortablePlacement::After) {
        on_reorder(&mv);
    }

    assert_eq!(received, Some((0, 2)));
}

struct Harness {
    moves: Rc<RefCell<Vec<(usize, usize)>>>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let moves = self.moves.clone();
        Sortable::new("sortable")
            .items(
                ["a", "b", "c"]
                    .into_iter()
                    .map(|id| SortableItem::new(id).child(id)),
            )
            .on_reorder(move |mv, _, _| moves.borrow_mut().push((mv.from(), mv.to())))
    }
}

#[gpui::test]
fn keyboard_move_reports_from_and_to(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| crate::init(cx));
    let moves = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view({
        let moves = moves.clone();
        move |_, _| Harness { moves }
    });

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("down").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });

    assert_eq!(&*moves.borrow(), &[(0, 1)]);
}
