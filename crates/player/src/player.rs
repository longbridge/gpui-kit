//! `VideoPlayer`: `Video` with gpui-component controls (a seek `Slider`, ghost icon `Button`s,
//! a time readout), themed by the active gpui-component theme, with keys in the `VideoPlayer`
//! key context. Several tracks (say, the cameras of one recording) show as a grid of labelled tiles, under one
//! set of controls. Its icons (play, pause, rotate-cw, undo-2, redo-2) are all in gpui-kit's
//! default `Assets`. `Sizable`: medium / large lay the controls out in two rows (timeline, then
//! skip back / play-pause / skip forward and time); small / xsmall, for tiles, use one compact
//! row (play-pause, timeline, time).

use gpui_kit::base::{StyledExt as _, TestSupportExt as _, h_flex, v_flex};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable, Size};
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, ParentElement as _, RenderOnce, SharedString, StyleRefinement, Styled,
    Window, actions, div, hsla, prelude::FluentBuilder as _, px, rgb, white,
};

use crate::{Video, VideoState};

pub(crate) const CONTEXT: &str = "VideoPlayer";

actions!(video_player, [TogglePlay, SeekBack, SeekForward]);

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePlay, Some(CONTEXT)),
        KeyBinding::new("left", SeekBack, Some(CONTEXT)),
        KeyBinding::new("right", SeekForward, Some(CONTEXT)),
    ]);
}

/// The tracks' pictures: one fills the area; more are tiles in a grid (as square as fits),
/// each labelled with its track's name.
fn pictures(s: &Entity<VideoState>, names: Vec<SharedString>, compact: bool) -> AnyElement {
    if names.len() <= 1 {
        return Video::new(s).into_any_element();
    }
    let n = names.len();
    let cols = (n as f64).sqrt().ceil() as usize;
    let tile = |i: usize, name: SharedString| {
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(Video::new(s).track(i))
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(4.))
                    .px(px(4.))
                    .rounded(px(3.))
                    .bg(hsla(0., 0., 0., 0.55))
                    .text_color(white())
                    .when(compact, |d| d.text_xs())
                    .when(!compact, |d| d.text_sm())
                    .child(name),
            )
    };
    let mut names = names.into_iter().enumerate().peekable();
    let mut rows = Vec::new();
    while names.peek().is_some() {
        let row: Vec<_> = names.by_ref().take(cols).collect();
        let empty = cols - row.len();
        rows.push(
            h_flex()
                .flex_1()
                .min_h_0()
                .gap(px(2.))
                .children(row.into_iter().map(|(i, name)| tile(i, name)))
                .children((0..empty).map(|_| div().flex_1())),
        );
    }
    v_flex()
        .size_full()
        .gap(px(2.))
        .bg(rgb(0x000000))
        .children(rows)
        .into_any_element()
}

/// m:ss.s
fn fmt_time(s: f64) -> String {
    let s = s.max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

#[derive(IntoElement)]
pub struct VideoPlayer {
    state: Entity<VideoState>,
    style: StyleRefinement,
    skip_secs: f64,
    size: Size,
}

impl VideoPlayer {
    pub fn new(state: &Entity<VideoState>) -> Self {
        Self {
            state: state.clone(),
            style: StyleRefinement::default(),
            skip_secs: 5.0,
            size: Size::default(),
        }
    }

    /// How far the skip buttons and arrow keys move (default 5 s).
    pub fn skip_secs(mut self, secs: f64) -> Self {
        self.skip_secs = secs;
        self
    }
}

impl Styled for VideoPlayer {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Sizable for VideoPlayer {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for VideoPlayer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let s = &self.state;
        let (focus, status, position, duration, slider, names) = {
            let state = s.read(cx);
            let names = (0..state.track_count())
                .filter_map(|i| state.track_name(i))
                .collect();
            (
                state.focus_handle(cx),
                state.status(),
                state.position(),
                state.duration(),
                state.slider().clone(),
                names,
            )
        };
        // the timeline follows playback, but never undoes the user's click or drag
        if let Some(frac) = s.update(cx, |state, _| state.slider_sync()) {
            slider.update(cx, |sl, cx| sl.set_value(frac, window, cx));
        }

        let theme = cx.theme();
        let compact = matches!(self.size, Size::XSmall | Size::Small);
        let skip = self.skip_secs;
        let time = format!(
            "{} / {}",
            fmt_time(position),
            duration.map_or("--:--".into(), fmt_time)
        );
        let play_label = if status.playing {
            "Pause"
        } else if status.ended {
            "Replay"
        } else {
            "Play"
        };

        let play = Button::new("play")
            .ghost()
            .with_size(self.size)
            .icon(if status.playing {
                IconName::Pause
            } else if status.ended {
                IconName::RotateCw
            } else {
                IconName::Play
            })
            .accessibility_label(play_label)
            .tooltip(play_label)
            .on_click(window.listener_for(s, |state, _, _, cx| state.toggle(cx)));
        // "timeline" is the whole track (the "Seek" label sits on the slider's thumb); observed
        // for tests only, a no-op without gpui-kit's test-support
        let timeline = div().id("timeline").test_support().w_full().child(
            Slider::new(&slider)
                .horizontal()
                .accessibility_label("Seek"),
        );
        let time = div()
            .flex_none()
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.muted_foreground)
            .when(compact, |d| d.text_xs())
            .when(!compact, |d| d.text_sm())
            .child(time);

        let controls = if compact {
            h_flex()
                .h(px(if self.size == Size::XSmall { 24. } else { 30. }))
                .px(px(6.))
                .gap(px(6.))
                .items_center()
                .child(play)
                .child(div().flex_1().min_w_0().child(timeline))
                .child(time)
        } else {
            let back = Button::new("back")
                .ghost()
                .with_size(self.size)
                .icon(IconName::Undo2)
                .accessibility_label(format!("Back {skip:.0} s"))
                .tooltip(format!("Back {skip:.0} s"))
                .on_click(window.listener_for(s, move |state, _, _, cx| state.seek_by(-skip, cx)));
            let forward = Button::new("forward")
                .ghost()
                .with_size(self.size)
                .icon(IconName::Redo2)
                .accessibility_label(format!("Forward {skip:.0} s"))
                .tooltip(format!("Forward {skip:.0} s"))
                .on_click(window.listener_for(s, move |state, _, _, cx| state.seek_by(skip, cx)));
            v_flex()
                .px(px(12.))
                .pt(px(10.))
                .pb(px(6.))
                .gap(px(6.))
                .child(timeline)
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(back)
                        .child(play)
                        .child(forward)
                        .child(div().ml(px(8.)).child(time)),
                )
        };

        let focus_on_click = focus.clone();
        v_flex()
            .id(ElementId::View(s.entity_id()))
            .key_context(CONTEXT)
            .track_focus(&focus)
            .on_action(window.listener_for(s, |state, _: &TogglePlay, _, cx| state.toggle(cx)))
            .on_action(window.listener_for(s, move |state, _: &SeekBack, _, cx| {
                state.seek_by(-skip, cx)
            }))
            .on_action(
                window.listener_for(s, move |state, _: &SeekForward, _, cx| {
                    state.seek_by(skip, cx)
                }),
            )
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus_on_click, cx)
            })
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .refine_style(&self.style)
            .child(div().flex_1().min_h_0().child(pictures(s, names, compact)))
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(controls),
            )
    }
}
