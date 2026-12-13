//! Comments on picked elements, shown in the inspector's Comments tab.

use std::{collections::HashMap, fmt::Write as _};

use gpui::{
    AnchoredPositionMode, App, AppContext as _, Context, Entity, FocusHandle, Global, Inspector,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding, MouseUpEvent,
    ParentElement as _, Pixels, Point, SharedString, Styled, Subscription, WeakEntity, Window,
    WindowId, actions, anchored, canvas, deferred, div, prelude::FluentBuilder, px,
};

use crate::{
    ActiveTheme, IconName, Sizable, ThemeStyled as _,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
    h_flex,
    input::{Escape, InputEvent, Textarea, TextareaState},
    kbd::Kbd,
    scroll::ScrollableElement as _,
    v_flex,
};

actions!(inspector, [CommentOnElement]);

/// Register the shortcut that comments on an element, and drop a window's comments when it
/// closes.
pub(super) fn init(cx: &mut App) {
    cx.bind_keys(vec![
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-alt-c", CommentOnElement, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-alt-c", CommentOnElement, None),
    ]);

    cx.on_action(|_: &CommentOnElement, cx| {
        let Some(active_window) = cx.active_window() else {
            return;
        };

        cx.defer(move |cx| {
            _ = active_window.update(cx, |_, window, cx| {
                let comments = comments_for(window, cx);
                let inspector = comments.update(cx, |comments, _| {
                    comments.open = true;
                    comments.awaiting_pick = true;
                    comments.inspector.as_ref().and_then(WeakEntity::upgrade)
                });
                match inspector {
                    Some(inspector) => {
                        inspector.update(cx, |inspector, _| inspector.start_picking())
                    }
                    // A new inspector starts in picking mode.
                    None => window.toggle_inspector(cx),
                }
                window.refresh();
            });
        });
    });

    cx.on_window_closed(|cx, window_id| {
        cx.default_global::<InspectorCommentsByWindow>()
            .0
            .remove(&window_id);
    })
    .detach();
}

/// Comments for each window, kept while its inspector is closed so they are not lost.
#[derive(Default)]
struct InspectorCommentsByWindow(HashMap<WindowId, Entity<InspectorComments>>);

impl Global for InspectorCommentsByWindow {}

pub(super) fn comments_for(window: &Window, cx: &mut App) -> Entity<InspectorComments> {
    let window_id = window.window_handle().window_id();
    if let Some(comments) = cx
        .default_global::<InspectorCommentsByWindow>()
        .0
        .get(&window_id)
    {
        return comments.clone();
    }
    let comments = cx.new(|_| InspectorComments::default());
    cx.global_mut::<InspectorCommentsByWindow>()
        .0
        .insert(window_id, comments.clone());
    comments
}

/// Comments left on picked elements, copied as Markdown to hand to a person or an agent.
#[derive(Default)]
pub(super) struct InspectorComments {
    open: bool,
    items: Vec<InspectorComment>,
    next_id: usize,
    /// Set by `CommentOnElement`, so the next picked element gets a comment box.
    awaiting_pick: bool,
    draft: Option<CommentDraft>,
    /// The open inspector, held weakly so closing it drops it and the shortcut opens a new one.
    inspector: Option<WeakEntity<Inspector>>,
}

struct InspectorComment {
    id: usize,
    source_location: SharedString,
    element_id: SharedString,
    text: SharedString,
}

struct CommentDraft {
    source_location: SharedString,
    element_id: SharedString,
    position: Point<Pixels>,
    input: Entity<TextareaState>,
    restore_focus: Option<FocusHandle>,
    _subscription: Subscription,
}

impl InspectorComments {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    fn start(&mut self, id: &InspectorElementId, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .submit_on_enter(true)
                .placeholder("Add a comment")
        });
        let _subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save(window, cx);
            }
        });
        let restore_focus = window.focused(cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.draft = Some(CommentDraft {
            source_location: format!("{}", id.path.source_location).into(),
            element_id: element_id_without_views(id).into(),
            position: window.mouse_position(),
            input,
            restore_focus,
            _subscription,
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = &self.draft {
            let text = draft.input.read(cx).value().trim().to_string();
            if !text.is_empty() {
                self.next_id += 1;
                self.items.push(InspectorComment {
                    id: self.next_id,
                    source_location: draft.source_location.clone(),
                    element_id: draft.element_id.clone(),
                    text: text.into(),
                });
            }
        }
        self.close_draft(window, cx);
    }

    fn close_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.draft.take().and_then(|draft| draft.restore_focus) {
            window.focus(&focus, cx);
        }
        cx.notify();
    }
}

/// The element's global id, which names its parent views and call sites, without the view
/// entity numbers that change on every run.
fn element_id_without_views(id: &InspectorElementId) -> String {
    format!("{}", id.path.global_id)
        .split('.')
        .filter(|part| {
            !part
                .strip_prefix("view-")
                .is_some_and(|number| number.parse::<u64>().is_ok())
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn comments_to_markdown(comments: &[InspectorComment]) -> String {
    let mut markdown = String::new();
    for (index, comment) in comments.iter().enumerate() {
        _ = writeln!(
            markdown,
            "{}. `{}`\n   `{}`\n   {}",
            index + 1,
            comment.source_location,
            comment.element_id,
            comment.text
        );
    }
    markdown
}

pub(super) fn update_comments(
    comments: &Entity<InspectorComments>,
    inspector: &Inspector,
    window: &mut Window,
    cx: &mut Context<Inspector>,
) {
    let inspector_handle = Some(cx.entity().downgrade());
    if comments.read(cx).inspector != inspector_handle {
        comments.update(cx, |comments, _| comments.inspector = inspector_handle);
    }
    if !comments.read(cx).awaiting_pick || inspector.is_picking() {
        return;
    }
    let Some(id) = inspector.active_element_id().cloned() else {
        return;
    };
    comments.update(cx, |comments, _| comments.awaiting_pick = false);
    let comments = comments.clone();
    window.defer(cx, move |window, cx| {
        comments.update(cx, |comments, cx| comments.start(&id, window, cx));
    });
}

pub(super) fn render_comment_list(
    comments: &Entity<InspectorComments>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let items = &comments.read(cx).items;
    v_flex()
        .flex_1()
        .overflow_y_scrollbar()
        .p_3()
        .gap_y_3()
        .text_sm()
        .child(
            h_flex()
                .gap_x_2()
                .text_color(cx.theme().muted_foreground)
                .children(Kbd::binding_for_action(&CommentOnElement, None, window))
                .child(div().flex_1().child("to comment on an element"))
                .when(!items.is_empty(), |this| {
                    this.child(
                        Clipboard::new("copy-comments")
                            .tooltip("Copy as Markdown")
                            .accessibility_label("Copy comments as Markdown")
                            .value_fn({
                                let comments = comments.clone();
                                move |_, cx| comments_to_markdown(&comments.read(cx).items).into()
                            }),
                    )
                    .child(
                        Button::new("clear-comments")
                            .label("Clear")
                            .xsmall()
                            .ghost()
                            .on_click({
                                let comments = comments.clone();
                                move |_, _, cx| {
                                    comments.update(cx, |comments, cx| {
                                        comments.items.clear();
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                }),
        )
        .children(items.iter().map(|comment| {
            let id = comment.id;
            h_flex()
                .gap_x_2()
                .items_start()
                .child(
                    v_flex()
                        .flex_1()
                        .gap_y_1()
                        .overflow_x_hidden()
                        .child(comment.text.clone())
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(comment.source_location.clone()),
                        ),
                )
                .child(
                    Button::new(("delete-comment", id))
                        .icon(IconName::Close)
                        .xsmall()
                        .ghost()
                        .tooltip("Delete comment")
                        .accessibility_label("Delete comment")
                        .on_click({
                            let comments = comments.clone();
                            move |_, _, cx| {
                                comments.update(cx, |comments, cx| {
                                    comments.items.retain(|comment| comment.id != id);
                                    cx.notify();
                                });
                            }
                        }),
                )
        }))
}

pub(super) fn render_comment_draft(
    comments: &Entity<InspectorComments>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let draft = comments.read(cx).draft.as_ref()?;
    Some(deferred(
        anchored()
            .position_mode(AnchoredPositionMode::Window)
            .position(draft.position)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .occlude()
                    .w(px(280.))
                    .gap_y_1()
                    .p_2()
                    .popover_style(cx)
                    .on_mouse_down_out({
                        let comments = comments.clone();
                        move |_, window, cx| {
                            comments.update(cx, |comments, cx| comments.close_draft(window, cx));
                        }
                    })
                    .on_action({
                        let comments = comments.clone();
                        move |_: &Escape, window, cx| {
                            comments.update(cx, |comments, cx| comments.close_draft(window, cx));
                        }
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(draft.source_location.clone()),
                    )
                    .child(Textarea::new(&draft.input).small()),
            ),
    ))
}

/// GPUI does not redraw after a pick, so the comment box would wait for the next frame.
pub(super) fn render_redraw_after_pick(
    comments: &Entity<InspectorComments>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    comments.read(cx).awaiting_pick.then(|| {
        canvas(
            |_, _, _| {},
            |_, _, window, _| {
                window.on_mouse_event(|_: &MouseUpEvent, _, window, _| window.refresh())
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct PickTarget;

    impl gpui::Render for PickTarget {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, Styled as _};
            crate::h_flex().id("pick-target").size_full()
        }
    }

    /// The shortcut opens the inspector and picks; a picked element gets a comment box, Enter
    /// saves it, and Escape or a click outside closes it without saving.
    #[gpui::test]
    fn test_comment_on_element(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, Modifiers, point, px, size};

        cx.update(crate::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| PickTarget);
            crate::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(1200.), px(700.)));
        let comments = cx.update(|window, cx| {
            window.activate_window();
            comments_for(window, cx)
        });
        let pick = |cx: &mut gpui::VisualTestContext| {
            let in_app = point(px(100.), px(300.));
            cx.dispatch_action(CommentOnElement);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.update(|window, cx| window.is_inspector_picking(cx)));
            cx.simulate_mouse_move(in_app, None, Modifiers::none());
            cx.simulate_click(in_app, Modifiers::none());
            cx.run_until_parked();
        };

        pick(cx);
        assert!(cx.update(|_, cx| comments.read(cx).draft.is_some()));
        cx.simulate_input("Center it");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let comments = comments.read(cx);
            assert!(comments.draft.is_none());
            assert_eq!(comments.items.len(), 1);
            assert_eq!(comments.items[0].text.as_ref(), "Center it");
            let element_id = comments.items[0].element_id.as_ref();
            assert!(element_id.ends_with("pick-target"), "{element_id}");
            assert!(!element_id.contains("view-"), "{element_id}");
            // `h_flex` passes on its caller, so the comment points here and not at the helper.
            let source_location = comments.items[0].source_location.as_ref();
            assert!(source_location.contains("comments.rs"), "{source_location}");
        });

        // A click outside the comment box closes it without saving.
        pick(cx);
        cx.simulate_input("Less padding");
        cx.simulate_click(point(px(400.), px(500.)), Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let comments = comments.read(cx);
            assert!(comments.draft.is_none());
            assert_eq!(comments.items.len(), 1);
        });

        // Closing the inspector keeps the comments, and the shortcut opens it again.
        cx.update(|window, cx| window.toggle_inspector(cx));
        pick(cx);
        assert!(cx.update(|_, cx| comments.read(cx).draft.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let comments = comments.read(cx);
            assert!(comments.draft.is_none());
            assert_eq!(comments.items.len(), 1);
        });

        // Closing the window drops its comments.
        let weak_comments = comments.downgrade();
        drop(comments);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(weak_comments.upgrade().is_none());
    }

    #[test]
    fn test_comments_to_markdown() {
        let comments = [
            InspectorComment {
                id: 1,
                source_location: "src/app.rs:10:5".into(),
                element_id: "root.src/app.rs:10:5".into(),
                text: "Center it".into(),
            },
            InspectorComment {
                id: 2,
                source_location: "src/list.rs:3:9".into(),
                element_id: "root.list".into(),
                text: "Too much padding".into(),
            },
        ];
        assert_eq!(
            comments_to_markdown(&comments),
            "1. `src/app.rs:10:5`\n   `root.src/app.rs:10:5`\n   Center it\n\
             2. `src/list.rs:3:9`\n   `root.list`\n   Too much padding\n"
        );
    }
}
