//! `Video`: one track's picture alone, letterboxed (aspect kept, black bars) into the element's
//! bounds. On macOS a VideoToolbox frame is painted as a GPU surface straight from the decoder's
//! buffer; otherwise the frame is a BGRA image (converted on the decoder thread).

use gpui_kit::base::StyledExt as _;
use gpui_kit::{
    App, Bounds, Corners, Entity, IntoElement, ParentElement as _, Pixels, RenderOnce,
    StyleRefinement, Styled, Window, canvas, div, point, px, rgb, size,
};

use crate::VideoState;
use crate::state::Picture;

#[derive(IntoElement)]
pub struct Video {
    state: Entity<VideoState>,
    track: usize,
    style: StyleRefinement,
}

impl Video {
    /// The state's first track (a file's only one).
    pub fn new(state: &Entity<VideoState>) -> Self {
        Self {
            state: state.clone(),
            track: 0,
            style: StyleRefinement::default(),
        }
    }

    /// Which track to show, in `VideoState::tracks` order.
    pub fn track(mut self, track: usize) -> Self {
        self.track = track;
        self
    }
}

impl Styled for Video {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// The largest rect with the frame's aspect ratio, centred in `bounds`.
fn letterbox(bounds: Bounds<Pixels>, (w, h): (u32, u32)) -> Bounds<Pixels> {
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let scale = (bw / w as f32).min(bh / h as f32);
    let (pw, ph) = (w as f32 * scale, h as f32 * scale);
    Bounds {
        origin: point(
            bounds.origin.x + px((bw - pw) / 2.0),
            bounds.origin.y + px((bh - ph) / 2.0),
        ),
        size: size(px(pw), px(ph)),
    }
}

impl RenderOnce for Video {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // reading the state here is what makes its notify (a new frame) redraw this view
        let track = self.track;
        let frame = self
            .state
            .update(cx, |state, _| state.prepare_frame(track, window));
        let state = self.state.clone();
        div()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x000000))
            .refine_style(&self.style)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let Some((picture, frame_size)) = frame else {
                            return;
                        };
                        let r = letterbox(bounds, frame_size);
                        state.update(cx, |state, _| state.set_picture_bounds(track, r));
                        match picture {
                            Picture::Image(image) => {
                                let _ =
                                    window.paint_image(r, r, Corners::default(), image, 0, false);
                            }
                            // the decoder's own buffer: no CPU copy, no atlas upload
                            #[cfg(target_os = "macos")]
                            Picture::Surface(pb) => window.paint_surface(r, pb.cf().clone()),
                        }
                    },
                )
                .size_full(),
            )
    }
}
