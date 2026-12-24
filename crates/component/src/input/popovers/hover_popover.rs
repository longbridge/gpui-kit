use std::{ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Element, ElementId, Entity,
    InteractiveElement, IntoElement, MouseExitEvent, MouseMoveEvent, ParentElement as _, Pixels,
    Point, Render, Style, StyleRefinement, Styled, Window, deferred, div, point, px,
};

use gpui_base::TestSupportExt as _;

use crate::beyond_window::{ExtendBeyondWindow as _, beyond_window_area};
use crate::window_border::window_frame_bounds;
use crate::{
    ActiveTheme as _, StyledExt, ThemeStyled as _,
    input::{EditorState, popovers::render_markdown},
    scroll::ScrollableElement as _,
};

pub struct HoverPopover {
    editor: Entity<EditorState>,
    /// The symbol range byte of the hover trigger.
    pub(crate) symbol_range: Range<usize>,
    pub(crate) hover: Rc<lsp_types::Hover>,
}

impl HoverPopover {
    pub fn new(
        editor: Entity<EditorState>,
        symbol_range: Range<usize>,
        hover: &lsp_types::Hover,
        cx: &mut App,
    ) -> Entity<Self> {
        let hover = Rc::new(hover.clone());

        cx.new(|_| Self {
            editor,
            symbol_range,
            hover,
        })
    }
}

impl Render for HoverPopover {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let contents = match self.hover.contents.clone() {
            lsp_types::HoverContents::Scalar(scalar) => match scalar {
                lsp_types::MarkedString::String(s) => s,
                lsp_types::MarkedString::LanguageString(ls) => ls.value,
            },
            lsp_types::HoverContents::Array(arr) => arr
                .into_iter()
                .map(|item| match item {
                    lsp_types::MarkedString::String(s) => s,
                    lsp_types::MarkedString::LanguageString(ls) => ls.value,
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
            lsp_types::HoverContents::Markup(markup) => markup.value,
        };

        Popover::new(
            "hover-popover",
            self.editor.clone(),
            self.symbol_range.clone(),
            move |window, cx| render_markdown("message", contents.clone(), window, cx),
        )
        .into_any_element()
    }
}

pub(crate) struct Popover {
    id: ElementId,
    style: StyleRefinement,
    editor: Entity<EditorState>,
    range: Range<usize>,
    content_builder: Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>,
}

impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Popover {
    pub fn new<F, E>(
        id: impl Into<ElementId>,
        editor: Entity<EditorState>,
        range: Range<usize>,
        f: F,
    ) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        Self {
            id: id.into(),
            editor,
            range,
            style: StyleRefinement::default(),
            content_builder: Rc::new(move |window, cx| (f)(window, cx).into_any_element()),
        }
    }

    /// Get the bounds of the range in the editor, if it is visible.
    fn trigger_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let editor = self.editor.read(cx);
        editor.range_to_bounds(&self.range)
    }
}

/// The popover's layer, positioned while it prepaints: shown beyond the
/// window, it fits the area around the window instead of the window.
impl Element for Popover {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let Some(trigger_bounds) = self.trigger_bounds(cx) else {
            return (div().into_any_element().request_layout(window, cx), None);
        };
        let mut layer = deferred(PopoverSurface {
            editor: self.editor.clone(),
            trigger_bounds,
            style: self.style.clone(),
            content_builder: self.content_builder.clone(),
            content: None,
        })
        .with_priority(gpui_base::layer_priority(gpui_base::POPUP_PRIORITY))
        .extend_beyond_window(cx)
        .into_any_element();
        (layer.request_layout(window, cx), Some(layer))
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        layer: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(layer) = layer {
            layer.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        layer: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(layer) = layer {
            layer.paint(window, cx);
        }
    }
}

/// The popover itself, inside its deferred layer, so that it is placed and
/// closed from within the layer: placed against the area it may take, and
/// closed by a press outside it, including one the window cannot see when the
/// layer is shown beyond the window.
struct PopoverSurface {
    editor: Entity<EditorState>,
    trigger_bounds: Bounds<Pixels>,
    style: StyleRefinement,
    content_builder: Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>,
    content: Option<(AnyElement, Bounds<Pixels>)>,
}

impl Element for PopoverSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        // The real layout happens in prepaint, once the room is known.
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let trigger_bounds = self.trigger_bounds;
        let room = beyond_window_area(window).unwrap_or_else(|| window_frame_bounds(window));

        // Resolve both constraints against the room before measuring Markdown.
        // A readable maximum width makes prose wrap, while the single scroll owner
        // bounds long signatures and documentation without shrinking their rows.
        let inset = window.rem_size() * 0.5;
        let max_width = (window.rem_size() * 32.).min((room.size.width - inset * 2).max(px(0.)));
        let top_space = (trigger_bounds.top() - room.top() - inset).max(px(0.));
        let bottom_space = (room.bottom() - trigger_bounds.bottom() - inset).max(px(0.));
        let max_height = (window.rem_size() * 20.).min(top_space.max(bottom_space));

        // Shrink a short hover to its text (#4857): measure the body's natural
        // width once, then lay the popover out at no more than the readable width.
        let natural_width = div()
            .p_2()
            .font_family(cx.theme().font_family.clone())
            .text_sm()
            .child((self.content_builder)(window, cx))
            .into_any_element()
            .layout_as_root(
                gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                window,
                cx,
            )
            .width;
        let width = natural_width
            .ceil()
            .clamp((window.rem_size() * 4.).min(max_width), max_width);

        let editor = self.editor.clone();
        let mut content = div()
            .id("hover-popover-content")
            .test_support()
            .flex_none()
            .occlude()
            .font_family(cx.theme().font_family.clone())
            .text_sm()
            .popover_style(cx)
            .w(width)
            .max_h(max_height)
            .refine_style(&self.style)
            .on_scroll(|_, _, cx| cx.stop_propagation())
            // The popover's layer sees the press before the editor. A
            // secondary press closes only the popover, so the editor can
            // still follow the armed definition under it (#4491); any other
            // press also cancels a pending hover request.
            .on_mouse_down_out(move |event, _, cx| {
                let follows_definition = event.modifiers.secondary(cx) && !event.modifiers.alt;
                editor.update(cx, |editor, cx| {
                    if follows_definition {
                        editor.dismiss_hover_popover(cx);
                    } else {
                        editor.clear_hover_state(cx);
                    }
                });
            })
            .child(
                div()
                    .max_h(max_height)
                    .child(
                        div()
                            .id("hover-popover-body")
                            .test_support()
                            .p_2()
                            .child((self.content_builder)(window, cx)),
                    )
                    .overflow_y_scrollbar(),
            )
            .into_any_element();

        let size = content.layout_as_root(AvailableSpace::min_size(), window, cx);
        let y = if size.height <= top_space {
            trigger_bounds.top() - size.height
        } else {
            trigger_bounds.bottom()
        };
        let origin = point(
            trigger_bounds
                .left()
                .min(room.right() - inset - size.width)
                .max(room.left() + inset),
            y.min(room.bottom() - inset - size.height)
                .max(room.top() + inset),
        );
        content.prepaint_at(origin, window, cx);
        self.content = Some((content, Bounds::new(origin, size)));
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((content, bounds)) = self.content.as_mut() else {
            return;
        };
        content.paint(window, cx);

        // The pointer leaving the trigger and the popover, and the gap between
        // them, closes it.
        let keep_open_region = self.trigger_bounds.union(bounds);
        window.on_mouse_event({
            let editor = self.editor.clone();
            move |event: &MouseMoveEvent, _, _, cx| {
                if !keep_open_region.contains(&event.position) {
                    editor.update(cx, |editor, cx| editor.clear_hover_state(cx));
                }
            }
        });
        // So does it leaving the window, also from the popover's part beyond
        // it, which no move in the window follows.
        let editor = self.editor.clone();
        window.on_mouse_event(move |event: &MouseExitEvent, _, window, cx| {
            let viewport = Bounds::new(Point::default(), window.viewport_size());
            if !viewport.contains(&event.position) || !keep_open_region.contains(&event.position) {
                editor.update(cx, |editor, cx| editor.clear_hover_state(cx));
            }
        })
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use gpui::{MouseButton, TestAppContext, VisualTestContext, WindowBounds, WindowOptions, size};
    use lsp_types::{Hover, HoverContents, MarkedString};

    use super::*;
    use crate::input::Editor;

    /// An editor 60px tall at the top of the window, blank below it.
    struct Probe {
        state: Entity<EditorState>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(div().h(px(60.)).child(Editor::new(&self.state).size_full()))
        }
    }

    fn draw(cx: &mut VisualTestContext, state: &Entity<EditorState>) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                state.update(cx, |_, cx| cx.notify());
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
    }

    /// A window `height` tall whose editor shows a hover popover over its
    /// first word.
    fn hover(cx: &mut TestAppContext, height: f32) -> (Entity<EditorState>, VisualTestContext) {
        cx.update(crate::init);
        let editor_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Default::default(),
                        size: size(px(600.), px(height)),
                    })),
                    ..Default::default()
                },
                {
                    let editor_slot = editor_slot.clone();
                    move |window, cx| {
                        let state =
                            cx.new(|cx| EditorState::new(window, cx).default_value("value"));
                        *editor_slot.borrow_mut() = Some(state.clone());
                        let probe = cx.new(|_| Probe { state });
                        cx.new(|cx| crate::Root::new(probe, window, cx))
                    }
                },
            )
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let editor = editor_slot.take();
        let state = editor.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        draw(&mut cx, &state);
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                state.present_hover(
                    0..5,
                    Hover {
                        contents: HoverContents::Scalar(MarkedString::String(
                            "A line of documentation.\n\nAnother paragraph.\n\nA third one.".into(),
                        )),
                        range: None,
                    },
                    cx,
                )
            })
        });
        draw(&mut cx, &state);
        (state, cx)
    }

    fn popover(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.update(|window, _| {
            gpui_base::test_support::find(window, &[], &ElementId::from("hover-popover-content"))
                .map(|popover| popover.bounds())
        })
    }

    /// The popover closes on a press outside it, which it listens for inside
    /// its own layer, and stays open for a press inside it.
    #[gpui::test]
    fn the_hover_popover_closes_on_a_press_outside_it(cx: &mut TestAppContext) {
        let (state, mut cx) = hover(cx, 400.);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| state.read(cx).hover_popover().is_some())
        };
        let bounds = popover(&mut cx).expect("the popover is shown");

        cx.simulate_mouse_down(bounds.center(), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(bounds.center(), MouseButton::Left, Default::default());
        assert!(shown(&mut cx), "a press inside it");

        cx.simulate_mouse_down(
            point(px(500.), px(350.)),
            MouseButton::Left,
            Default::default(),
        );
        assert!(!shown(&mut cx), "a press outside it");
    }

    /// The pointer leaving the window closes the popover with no move
    /// outside it first; an exit onto it, as from its own panel, does not.
    #[gpui::test]
    fn the_hover_popover_closes_when_the_pointer_leaves_the_window(cx: &mut TestAppContext) {
        let (state, mut cx) = hover(cx, 400.);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| state.read(cx).hover_popover().is_some())
        };
        let bounds = popover(&mut cx).expect("the popover is shown");
        let exit = |position| MouseExitEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        };

        cx.simulate_event(exit(bounds.center()));
        assert!(shown(&mut cx), "an exit onto the popover");

        cx.simulate_event(exit(point(px(-10.), px(350.))));
        assert!(!shown(&mut cx), "an exit outside it");
    }

    /// Leaving the window from the popover's part beyond it closes the
    /// popover, though the pointer was last on the popover.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn the_hover_popover_closes_when_the_pointer_leaves_its_part_beyond_the_window(
        cx: &mut TestAppContext,
    ) {
        let (state, mut cx) = hover(cx, 80.);
        cx.update(|window, _| {
            window.simulate_popup_room(Some(Bounds::new(
                point(px(-500.), px(-500.)),
                size(px(2000.), px(2000.)),
            )))
        });
        draw(&mut cx, &state);
        let beyond = popover(&mut cx).expect("the popover is shown");
        let y = if beyond.top() < px(0.) {
            beyond.top() + px(1.)
        } else {
            beyond.bottom() - px(1.)
        };
        assert!(y < px(0.) || y > px(80.), "{beyond:?}");

        cx.simulate_event(MouseExitEvent {
            position: point(beyond.center().x, y),
            pressed_button: None,
            modifiers: Default::default(),
        });
        assert!(cx.update(|_, cx| state.read(cx).hover_popover().is_none()));
    }

    /// Placed while its layer prepaints, the popover fits the area beyond the
    /// window where the platform can show it there: in a short window it opens
    /// at its full height past the window's edge instead of being cut to the
    /// room left in the window.
    #[cfg(feature = "gpui-fast")]
    #[gpui::test]
    fn the_hover_popover_extends_past_its_window_where_it_may(cx: &mut TestAppContext) {
        let (state, mut cx) = hover(cx, 80.);
        let in_window = popover(&mut cx).expect("the popover is shown");

        cx.update(|window, _| {
            window.simulate_popup_room(Some(Bounds::new(
                point(px(-500.), px(-500.)),
                size(px(2000.), px(2000.)),
            )))
        });
        draw(&mut cx, &state);
        let beyond = popover(&mut cx).expect("the popover is shown");

        assert!(
            beyond.size.height > in_window.size.height,
            "{beyond:?} vs {in_window:?}"
        );
        assert!(
            beyond.top() < px(0.) || beyond.bottom() > px(80.),
            "{beyond:?}"
        );

        // A press the window cannot see (its title bar, another app) closes it.
        cx.update(|window, cx| {
            window.dispatch_event(gpui::PopupFrame::outside_press(), cx);
        });
        assert!(cx.update(|_, cx| state.read(cx).hover_popover().is_none()));
    }
}
