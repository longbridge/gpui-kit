use std::rc::Rc;

use gpui_base::{LayoutDirection, LogicalStyledExt as _};

use crate::{
    ActiveTheme, Icon, IconName, InteractiveElementExt as _, Sizable as _, StyledExt, h_flex,
};
#[cfg(target_os = "linux")]
use gpui::Subscription;
use gpui::{
    AnyElement, App, Background, ClickEvent, Context, Corners, Decorations, DefiniteLength, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Render, RenderOnce, Rgba,
    Role, StatefulInteractiveElement as _, StyleRefinement, Styled, TitlebarOptions, Window,
    WindowButton, WindowButtonLayout, WindowControlArea, WindowOptions, div, linear_color_stop,
    linear_gradient, prelude::FluentBuilder as _, px, rems,
};
use gpui_base::TestSupportExt as _;
use rust_i18n::t;
use smallvec::SmallVec;

pub const TITLE_BAR_HEIGHT: Pixels = px(34.);
#[cfg(target_os = "macos")]
const TITLE_BAR_LEFT_PADDING: Pixels = px(80.);
#[cfg(not(target_os = "macos"))]
const TITLE_BAR_LEFT_PADDING: Pixels = px(12.);

fn default_title_bar_background(title_bar: Hsla, background: Hsla) -> Background {
    let title_bar_rgb = title_bar.to_rgb();
    let background_rgb = background.to_rgb();
    let mixed = Hsla::from(Rgba {
        r: title_bar_rgb.r * 0.55 + background_rgb.r * 0.45,
        g: title_bar_rgb.g * 0.55 + background_rgb.g * 0.45,
        b: title_bar_rgb.b * 0.55 + background_rgb.b * 0.45,
        a: title_bar_rgb.a * 0.55 + background_rgb.a * 0.45,
    });

    linear_gradient(
        180.,
        linear_color_stop(mixed, 0.),
        linear_color_stop(title_bar, 1.),
    )
}

/// TitleBar used to customize the appearance of the title bar.
///
/// We can put some elements inside the title bar.
#[derive(IntoElement)]
pub struct TitleBar {
    style: StyleRefinement,
    children: SmallVec<[AnyElement; 1]>,
    on_close_window: Option<Rc<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>>,
    window_controls: bool,
}

impl TitleBar {
    /// Create a new TitleBar.
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: SmallVec::new(),
            on_close_window: None,
            window_controls: true,
        }
    }

    /// Set whether the title bar draws the minimize, maximize and close buttons on
    /// Windows and Linux, default is `true`.
    ///
    /// Turn it off when the window puts its own window buttons among the title bar
    /// children. It does not touch macOS: the traffic lights belong to the system
    /// (hide them with `Window::set_native_titlebar_visibility`), and the start
    /// padding kept for them stays.
    pub fn window_controls(mut self, visible: bool) -> Self {
        self.window_controls = visible;
        self
    }

    /// Returns the default title bar options for compatible with the [`crate::TitleBar`].
    pub fn title_bar_options() -> TitlebarOptions {
        TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(gpui::point(px(9.0), px(9.0))),
        }
    }

    /// Returns the default window options for compatible with the [`crate::TitleBar`].
    ///
    /// Use this as the base of the [`WindowOptions`] of any window that renders a
    /// [`crate::TitleBar`], so the title bar owns dragging and double clicking itself:
    ///
    /// ```no_run
    /// # mod gpui_kit { pub use gpui::*; pub extern crate gpui_component as component; }
    /// # use gpui_kit::WindowOptions;
    /// # use gpui_kit::component::TitleBar;
    /// let options = WindowOptions {
    ///     window_min_size: None,
    ///     ..TitleBar::window_options()
    /// };
    /// ```
    pub fn window_options() -> WindowOptions {
        WindowOptions {
            titlebar: Some(Self::title_bar_options()),
            // The title bar draws itself and moves the window via `start_window_move`,
            // so AppKit must not treat it as a system window-move region. Otherwise macOS
            // handles title bar double clicks on its own (in addition to `on_double_click`
            // below) and delays title bar clicks while disambiguating double clicks.
            app_owns_titlebar_drag: true,
            ..Default::default()
        }
    }

    /// Add custom for close window event, default is None, then click X button will call `window.remove_window()`.
    /// Linux only, this will do nothing on other platforms.
    pub fn on_close_window(
        mut self,
        f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        if cfg!(target_os = "linux") {
            self.on_close_window = Some(Rc::new(Box::new(f)));
        }
        self
    }
}

// The Windows control buttons have a fixed width of 35px.
//
// We don't need implementation the click event for the control buttons.
// If user clicked in the bounds, the window event will be triggered.
#[derive(Clone)]
enum ControlIcon {
    Minimize,
    Restore,
    Maximize,
    Close {
        on_close_window: Option<Rc<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>>,
    },
}

fn window_button_layout(_cx: &App) -> WindowButtonLayout {
    #[cfg(target_os = "linux")]
    {
        _cx.button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default)
    }

    #[cfg(not(target_os = "linux"))]
    {
        WindowButtonLayout {
            left: [None; gpui::MAX_BUTTONS_PER_SIDE],
            right: [
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close),
            ],
        }
    }
}

fn supported_buttons(
    buttons: [Option<WindowButton>; gpui::MAX_BUTTONS_PER_SIDE],
    supported: gpui::WindowControls,
) -> SmallVec<[WindowButton; gpui::MAX_BUTTONS_PER_SIDE]> {
    buttons
        .into_iter()
        .flatten()
        .filter(|button| match button {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .collect()
}

impl ControlIcon {
    fn minimize() -> Self {
        Self::Minimize
    }

    fn restore() -> Self {
        Self::Restore
    }

    fn maximize() -> Self {
        Self::Maximize
    }

    fn close(on_close_window: Option<Rc<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>>) -> Self {
        Self::Close { on_close_window }
    }

    fn id(&self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Restore => "restore",
            Self::Maximize => "maximize",
            Self::Close { .. } => "close",
        }
    }

    /// The name assistive technology reads for the button, which has only an
    /// icon.
    fn label(&self) -> String {
        match self {
            Self::Minimize => t!("TitleBar.minimize"),
            Self::Restore => t!("TitleBar.restore"),
            Self::Maximize => t!("TitleBar.maximize"),
            Self::Close { .. } => t!("TitleBar.close"),
        }
        .to_string()
    }

    fn icon(&self) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::Restore => IconName::WindowRestore,
            Self::Maximize => IconName::WindowMaximize,
            Self::Close { .. } => IconName::WindowClose,
        }
    }

    fn window_control_area(&self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Restore | Self::Maximize => WindowControlArea::Max,
            Self::Close { .. } => WindowControlArea::Close,
        }
    }

    fn is_close(&self) -> bool {
        matches!(self, Self::Close { .. })
    }

    #[inline]
    fn hover_fg(&self, cx: &App) -> Hsla {
        if self.is_close() {
            cx.theme().danger_foreground
        } else {
            cx.theme().secondary_foreground
        }
    }

    #[inline]
    fn hover_bg(&self, cx: &App) -> Hsla {
        if self.is_close() {
            cx.theme().danger
        } else {
            cx.theme().secondary_hover
        }
    }

    #[inline]
    fn active_bg(&self, cx: &mut App) -> Hsla {
        if self.is_close() {
            cx.theme().danger_active
        } else {
            cx.theme().secondary_active
        }
    }
}

/// One window control button.
#[derive(IntoElement)]
struct WindowControl {
    icon: ControlIcon,
    /// The share of a rounded window corner this button covers. GPUI clips
    /// children to a rectangle, so the title bar's rounding does not reach
    /// the hover and active backgrounds.
    corner_radii: Corners<Pixels>,
}

impl RenderOnce for WindowControl {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_linux = cfg!(target_os = "linux");
        let is_windows = cfg!(target_os = "windows");
        let icon = self.icon;
        let hover_fg = icon.hover_fg(cx);
        let hover_bg = icon.hover_bg(cx);
        let active_bg = icon.active_bg(cx);
        let clicked = icon.clone();
        let on_close_window = match &icon {
            ControlIcon::Close { on_close_window } => on_close_window.clone(),
            _ => None,
        };

        div()
            .id(icon.id())
            .test_support()
            .role(Role::Button)
            .aria_label(icon.label())
            .flex()
            .w(TITLE_BAR_HEIGHT)
            .h_full()
            .flex_shrink_0()
            .justify_center()
            .content_center()
            .items_center()
            .rounded_tl(self.corner_radii.top_left)
            .rounded_tr(self.corner_radii.top_right)
            .hover(|style| style.bg(hover_bg).text_color(hover_fg))
            .active(|style| style.bg(active_bg).text_color(hover_fg))
            .when(is_windows, |this| {
                this.window_control_area(icon.window_control_area())
                    // Windows acts on the button through the caption hit test.
                    // Mark the press as taken so the bar does not read it, plus
                    // any drift, as the start of a window move: that move
                    // releases the mouse capture the press holds, and the click
                    // is lost. Propagation is left alone so the native press
                    // still ends in the button's action.
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
            })
            .when(is_linux, |this| {
                this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    match clicked {
                        ControlIcon::Minimize => window.minimize_window(),
                        ControlIcon::Restore | ControlIcon::Maximize => window.zoom_window(),
                        ControlIcon::Close { .. } => {
                            if let Some(f) = on_close_window.clone() {
                                f(&ClickEvent::default(), window, cx);
                            } else {
                                window.remove_window();
                            }
                        }
                    }
                })
            })
            .child(Icon::new(icon.icon()).small())
    }
}

/// The corner radii of the button at `ix` of `count` in a group whose outer
/// corners are `corner_radii`: only the outermost buttons meet the window's
/// corner.
fn control_corner_radii(
    ix: usize,
    count: usize,
    corner_radii: Corners<Pixels>,
    rtl: bool,
) -> Corners<Pixels> {
    // The group is a `flex_row_dir` row, laid out from the right in RTL.
    let (leftmost, rightmost) = if rtl { (count - 1, 0) } else { (0, count - 1) };
    Corners {
        top_left: if ix == leftmost {
            corner_radii.top_left
        } else {
            px(0.)
        },
        top_right: if ix == rightmost {
            corner_radii.top_right
        } else {
            px(0.)
        },
        ..Default::default()
    }
}

#[derive(IntoElement)]
struct WindowControls {
    id: &'static str,
    buttons: [Option<WindowButton>; gpui::MAX_BUTTONS_PER_SIDE],
    /// The window corner this group sits in: its top-left radius at the left
    /// edge of the title bar, its top-right radius at the right edge.
    corner_radii: Corners<Pixels>,
    on_close_window: Option<Rc<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>>,
}

impl RenderOnce for WindowControls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if cfg!(target_os = "macos") || cfg!(target_family = "wasm") {
            return div().id(self.id).test_support();
        }

        // Under server-side decorations the window manager already renders
        // its own title bar, complete with min/max/close; drawing ours as
        // well stacks a duplicate set of controls on top of it (most
        // visibly two close buttons). gpui falls back to server-side
        // decorations on X11 sessions without a compositor, and a Wayland
        // compositor may grant server mode even when client mode was
        // requested. Skip ours unless this window is actually client-side
        // decorated, mirroring the `is_client_decorated` gating of the
        // title bar's window-menu overlay.
        #[cfg(target_os = "linux")]
        if !matches!(window.window_decorations(), Decorations::Client { .. }) {
            return div().id(self.id).test_support();
        }

        // The window manager declares which controls it can honor; a tiling
        // compositor may support neither minimize nor maximize.
        let buttons = supported_buttons(self.buttons, window.window_controls());
        let count = buttons.len();
        let rtl = LayoutDirection::global(cx).is_rtl();

        // In RTL the controls sit on the start (left) edge, close outermost.
        h_flex()
            .flex_row_dir(cx)
            .id(self.id)
            .test_support()
            .items_center()
            .flex_shrink_0()
            .h_full()
            .children(
                buttons
                    .into_iter()
                    .enumerate()
                    .map(|(ix, button)| WindowControl {
                        icon: match button {
                            WindowButton::Minimize => ControlIcon::minimize(),
                            WindowButton::Maximize if window.is_maximized() => {
                                ControlIcon::restore()
                            }
                            WindowButton::Maximize => ControlIcon::maximize(),
                            WindowButton::Close => ControlIcon::close(self.on_close_window.clone()),
                        },
                        corner_radii: control_corner_radii(ix, count, self.corner_radii, rtl),
                    }),
            )
    }
}

impl Styled for TitleBar {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for TitleBar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

struct TitleBarState {
    should_move: bool,
    #[cfg(target_os = "linux")]
    // Keep the title bar in sync with system button-layout changes.
    _button_layout_subscription: Subscription,
}

// TODO: Remove this when GPUI has released v0.2.3
impl Render for TitleBarState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn title_bar_horizontal_padding(
    left_padding: Pixels,
    fullscreen_inset: Pixels,
    is_macos: bool,
    is_linux: bool,
    is_fullscreen: bool,
    is_rtl: bool,
) -> (Pixels, Pixels) {
    if is_linux {
        (left_padding, px(0.))
    } else if is_macos {
        // AppKit hides native traffic lights in fullscreen, so drop the
        // reserved traffic-light padding there to avoid a dead gap.
        let traffic_light_padding = if is_fullscreen { px(0.) } else { left_padding };
        if is_rtl {
            (traffic_light_padding, fullscreen_inset)
        } else {
            (traffic_light_padding + fullscreen_inset, px(0.))
        }
    } else if is_rtl {
        (px(0.), left_padding + fullscreen_inset)
    } else {
        (left_padding + fullscreen_inset, px(0.))
    }
}

impl RenderOnce for TitleBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let is_web = cfg!(target_family = "wasm");
        let is_linux = cfg!(target_os = "linux");
        let is_macos = cfg!(target_os = "macos");

        let state = window.use_state(cx, |_window, _state_cx| TitleBarState {
            should_move: false,
            #[cfg(target_os = "linux")]
            _button_layout_subscription: _state_cx
                .observe_button_layout_changed(_window, |_, _, cx| cx.notify()),
        });
        let radii = crate::window_corner_radii(window, cx);
        let button_layout = window_button_layout(cx);
        // The start controls (Linux only) sit after the bar's left padding,
        // so they round concentrically with the window corner. An absolute
        // padding the application sets moves them with it.
        let start_inset = match self.style.padding.left {
            Some(DefiniteLength::Absolute(length)) => length.to_pixels(window.rem_size()),
            _ => TITLE_BAR_LEFT_PADDING,
        };
        let start_corner = Corners {
            top_left: (radii.top_left - start_inset).max(px(0.)),
            ..Default::default()
        };
        // The end controls are flush with the end edge, which Linux keeps on
        // the right whatever the direction.
        let is_rtl = LayoutDirection::global(cx).is_rtl();
        // Fullscreen adds a start inset. Linux keeps it on the bar, after its
        // start controls; elsewhere it joins the outer padding, so a padding the
        // application sets covers it too.
        let fullscreen_inset = if window.is_fullscreen() && !is_linux {
            rems(0.75).to_pixels(window.rem_size())
        } else {
            px(0.)
        };
        let end_corner = if is_linux || !is_rtl {
            Corners {
                top_right: radii.top_right,
                ..Default::default()
            }
        } else {
            Corners {
                top_left: radii.top_left,
                ..Default::default()
            }
        };

        let (left_padding, right_padding) = title_bar_horizontal_padding(
            TITLE_BAR_LEFT_PADDING,
            fullscreen_inset,
            is_macos,
            is_linux,
            window.is_fullscreen(),
            is_rtl,
        );

        div().flex_shrink_0().child(
            div()
                .id("title-bar")
                .flex_row_dir(cx)
                .when(is_linux, |this| this.flex_row())
                .items_center()
                .justify_between()
                .h(TITLE_BAR_HEIGHT)
                // macOS draws its traffic lights on the left whatever the
                // direction while windowed, and hides them in fullscreen;
                // elsewhere the padding is on the start edge.
                .when(left_padding > px(0.), |this| this.pl(left_padding))
                .when(right_padding > px(0.), |this| this.pr(right_padding))
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .border_b_1()
                .border_color(cx.theme().title_bar_border)
                .bg(default_title_bar_background(
                    cx.theme().title_bar,
                    cx.theme().background,
                ))
                // The window controls inherit this, so a `text_color` given to
                // the bar reaches their icons too.
                .text_color(cx.theme().foreground)
                .refine_style(&self.style)
                .when(is_linux, |this| {
                    this.on_double_click(|_, window, _| window.zoom_window())
                })
                .when(is_macos, |this| {
                    this.on_double_click(|_, window, _| window.titlebar_double_click())
                })
                // After `on_double_click`, which is implemented for `Stateful` only.
                .test_support()
                .on_mouse_down_out(window.listener_for(&state, |state, _, _, _| {
                    state.should_move = false;
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    // A control that took the press, such as a Button or a
                    // focusable Select, prevents the default; its click must
                    // not turn into a window move on the smallest motion.
                    window.listener_for(&state, |state, _, window, cx| {
                        state.should_move = !window.default_prevented();
                        // The bar moves the window; it never starts a text
                        // selection. On Windows the press arrives through the
                        // caption hit test and the move loop swallows the
                        // release, so a started selection would follow the
                        // pointer afterwards.
                        crate::GlobalState::suppress_text_selection(cx);
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    window.listener_for(&state, |state, _, _, _| {
                        state.should_move = false;
                    }),
                )
                .on_mouse_move(window.listener_for(
                    &state,
                    |state, event: &gpui::MouseMoveEvent, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            state.should_move = false;
                            return;
                        }
                        if state.should_move {
                            state.should_move = false;
                            gpui_base::TextSelection::end(window, cx);
                            cx.stop_active_drag(window);
                            window.start_window_move();
                        }
                    },
                ))
                .when(is_linux && self.window_controls, |this| {
                    this.child(WindowControls {
                        id: "window-controls-start",
                        buttons: button_layout.left,
                        corner_radii: start_corner,
                        on_close_window: self.on_close_window.clone(),
                    })
                })
                .child(
                    h_flex()
                        .id("bar")
                        .h_full()
                        .justify_between()
                        .flex_shrink_0()
                        .flex_1()
                        // Without it the bar is never narrower than its content,
                        // and wide content pushes the window controls off the window.
                        .min_w_0()
                        .when(!is_web, |this| {
                            this.window_control_area(WindowControlArea::Drag)
                                .when(is_linux && window.is_fullscreen(), |this| {
                                    // Linux lays the bar out physically, so the
                                    // inset stays on the left in right-to-left.
                                    this.pl(rems(0.75))
                                })
                                .when(is_linux && is_client_decorated, |this| {
                                    this.child(
                                        div()
                                            .top_0()
                                            .left_0()
                                            .absolute()
                                            .size_full()
                                            .h_full()
                                            .on_mouse_down(
                                                MouseButton::Right,
                                                move |ev, window, _| {
                                                    window.show_window_menu(ev.position)
                                                },
                                            ),
                                    )
                                })
                        })
                        .children(self.children),
                )
                .when(self.window_controls, |this| {
                    this.child(WindowControls {
                        id: "window-controls",
                        buttons: button_layout.right,
                        corner_radii: end_corner,
                        on_close_window: self.on_close_window,
                    })
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Modifiers, Rgba, TestAppContext, VisualTestContext, linear_color_stop,
        linear_gradient, point, px,
    };
    use std::cell::Cell;

    use crate::button::Button;

    #[test]
    fn linux_window_controls_follow_layout_order_and_capabilities() {
        let layout = WindowButtonLayout {
            left: [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                None,
            ],
            right: [
                Some(WindowButton::Maximize),
                Some(WindowButton::Close),
                None,
            ],
        };
        let supported = gpui::WindowControls {
            fullscreen: true,
            maximize: false,
            minimize: true,
            window_menu: true,
        };

        assert_eq!(
            supported_buttons(layout.left, supported).as_slice(),
            [WindowButton::Close, WindowButton::Minimize]
        );
        assert_eq!(
            supported_buttons(layout.right, supported).as_slice(),
            [WindowButton::Close]
        );
    }

    const BUTTON: &str = "title-bar-button";

    struct BarWithButton {
        clicks: Rc<Cell<usize>>,
    }

    impl Render for BarWithButton {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            TitleBar::new().child(div().w(px(200.)).child("App")).child(
                Button::new("open")
                    .label("Open")
                    .debug_selector(|| BUTTON.to_string())
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
            )
        }
    }

    fn open(cx: &mut TestAppContext) -> (VisualTestContext, Rc<Cell<usize>>) {
        cx.update(crate::init);
        let clicks = Rc::new(Cell::new(0));
        let view = cx.new(|_| BarWithButton {
            clicks: clicks.clone(),
        });
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let view = view.clone();
                move |window, cx| cx.new(|cx| crate::Root::new(view.clone(), window, cx))
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (cx, clicks)
    }

    /// Press, move one pixel, release, as a hand often does.
    fn click_with_drift(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
        let drift = point(at.x + px(1.), at.y);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(drift, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(drift, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn a_press_on_a_control_keeps_its_click(cx: &mut TestAppContext) {
        let (mut cx, clicks) = open(cx);
        let at = cx
            .debug_bounds(BUTTON)
            .expect("the button is drawn")
            .center();
        click_with_drift(&mut cx, at);
        assert_eq!(clicks.get(), 1);
    }

    #[gpui::test]
    fn a_press_on_the_bar_does_not_start_a_text_selection(cx: &mut TestAppContext) {
        let (mut cx, _) = open(cx);
        let button = cx.debug_bounds(BUTTON).expect("the button is drawn");
        let bar = point(button.left() - px(100.), button.center().y);
        cx.simulate_mouse_down(bar, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert!(crate::GlobalState::is_text_selection_suppressed(cx)));
    }

    /// The test platform's `start_window_move` is `unimplemented!()`, so a
    /// press on the bar itself still reaching it shows up as this panic.
    #[gpui::test]
    #[should_panic(expected = "not implemented")]
    fn a_press_on_the_bar_itself_still_moves_the_window(cx: &mut TestAppContext) {
        let (mut cx, _) = open(cx);
        let button = cx.debug_bounds(BUTTON).expect("the button is drawn");
        click_with_drift(&mut cx, point(button.left() - px(100.), button.center().y));
    }

    const CONTENT: &str = "title-bar-content";

    const WIDE_CONTENT_END: &str = "title-bar-wide-content-end";

    struct WideBar;

    impl Render for WideBar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TitleBar::new().child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().w(px(5000.)).child("Tabs")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(10.))
                            .debug_selector(|| WIDE_CONTENT_END.to_string()),
                    ),
            )
        }
    }

    #[gpui::test]
    fn wide_content_stays_inside_the_window(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let view = cx.new(|_| WideBar);
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let view = view.clone();
                move |window, cx| cx.new(|cx| crate::Root::new(view.clone(), window, cx))
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let end = cx.debug_bounds(WIDE_CONTENT_END).expect("the end is drawn");
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(end.right() <= width, "{:?} > {:?}", end.right(), width);
    }

    struct Bar {
        window_controls: bool,
        start_padding: Option<Pixels>,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TitleBar::new()
                .window_controls(self.window_controls)
                .when_some(self.start_padding, |this, padding| this.pl(padding))
                .child(
                    div()
                        .w(px(100.))
                        .debug_selector(|| CONTENT.to_string())
                        .child("App"),
                )
        }
    }

    fn open_bar(
        window_controls: bool,
        start_padding: Option<Pixels>,
        cx: &mut TestAppContext,
    ) -> VisualTestContext {
        cx.update(crate::init);
        let view = cx.new(|_| Bar {
            window_controls,
            start_padding,
        });
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), {
                let view = view.clone();
                move |window, cx| cx.new(|cx| crate::Root::new(view.clone(), window, cx))
            })
        });
        let window = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx
    }

    #[cfg(feature = "test-support")]
    fn has_window_controls(cx: &mut VisualTestContext) -> bool {
        use gpui::ElementId;

        cx.update(|window, _| {
            gpui_base::test_support::find(window, &[], &ElementId::from("window-controls"))
                .is_some()
        })
    }

    fn content_start(cx: &mut VisualTestContext) -> Pixels {
        cx.debug_bounds(CONTENT)
            .expect("the content is drawn")
            .left()
    }

    fn enter_fullscreen(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.toggle_fullscreen();
            // A real platform reports the resize that comes with fullscreen,
            // which redraws every view; the test window does not.
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    #[cfg(feature = "test-support")]
    #[gpui::test]
    fn window_controls_can_be_turned_off(cx: &mut TestAppContext) {
        let mut shown = open_bar(true, None, cx);
        assert!(has_window_controls(&mut shown));
        let mut hidden = open_bar(false, None, cx);
        assert!(!has_window_controls(&mut hidden));
    }

    #[cfg(feature = "test-support")]
    #[cfg(not(any(target_os = "macos", target_family = "wasm")))]
    #[gpui::test]
    fn window_controls_are_named_buttons(cx: &mut TestAppContext) {
        use gpui::{ElementId, Role};

        let mut cx = open_bar(true, None, cx);
        // The bar draws its own controls only for client-side decorations;
        // the test window reports server-side ones by default.
        #[cfg(target_os = "linux")]
        {
            let window_handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_decorations_change(
                window_handle,
                Decorations::Client {
                    tiling: gpui::Tiling::default(),
                },
            );
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
        cx.update(|window, _| {
            let controls = [
                ("minimize", "Minimize"),
                ("maximize", "Maximize"),
                ("restore", "Restore"),
                ("close", "Close"),
            ]
            .into_iter()
            .filter_map(|(id, name)| {
                gpui_base::test_support::find(window, &[], &ElementId::from(id))
                    .map(|control| (id, name, control))
            })
            .collect::<Vec<_>>();
            assert!(
                controls.iter().any(|(id, _, _)| *id == "close"),
                "the close button is drawn"
            );
            for (id, name, control) in controls {
                assert_eq!(control.role(), Some(Role::Button), "{id}");
                assert_eq!(control.label(), Some(name), "{id}");
            }
        });
    }

    /// On Windows the controls act through the native caption hit test. A
    /// press on one that drifts by a pixel must stay the control's, not turn
    /// into a window move (the test platform panics in `start_window_move`).
    #[cfg(feature = "test-support")]
    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn a_press_on_a_window_control_does_not_move_the_window(cx: &mut TestAppContext) {
        use gpui::ElementId;

        let mut cx = open_bar(true, None, cx);
        let close = cx.update(|window, _| {
            gpui_base::test_support::find(window, &[], &ElementId::from("close"))
                .expect("the close button is drawn")
                .bounds()
        });
        click_with_drift(&mut cx, close.center());
    }

    #[gpui::test]
    fn fullscreen_adds_an_inset_to_the_default_padding(cx: &mut TestAppContext) {
        let mut cx = open_bar(true, None, cx);
        assert_eq!(content_start(&mut cx), TITLE_BAR_LEFT_PADDING);
        enter_fullscreen(&mut cx);
        let inset = cx.update(|window, _| rems(0.75).to_pixels(window.rem_size()));
        let expected = if cfg!(target_os = "macos") {
            inset
        } else {
            TITLE_BAR_LEFT_PADDING + inset
        };
        assert_eq!(content_start(&mut cx), expected);
    }

    #[test]
    fn macos_fullscreen_skips_traffic_light_padding() {
        let traffic_lights = px(80.);
        let inset = px(12.);

        assert_eq!(
            title_bar_horizontal_padding(traffic_lights, px(0.), true, false, false, false),
            (px(80.), px(0.))
        );
        assert_eq!(
            title_bar_horizontal_padding(traffic_lights, px(0.), true, false, false, true),
            (px(80.), px(0.))
        );
        assert_eq!(
            title_bar_horizontal_padding(traffic_lights, inset, true, false, true, false),
            (px(12.), px(0.))
        );
        assert_eq!(
            title_bar_horizontal_padding(traffic_lights, inset, true, false, true, true),
            (px(0.), px(12.))
        );
        // Non-macOS platforms keep their default start padding plus fullscreen inset.
        assert_eq!(
            title_bar_horizontal_padding(px(12.), inset, false, false, true, false),
            (px(24.), px(0.))
        );
        assert_eq!(
            title_bar_horizontal_padding(px(12.), inset, false, false, true, true),
            (px(0.), px(24.))
        );
        assert_eq!(
            title_bar_horizontal_padding(px(12.), px(0.), false, true, true, true),
            (px(12.), px(0.))
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn macos_fullscreen_drops_traffic_light_padding_in_rtl(cx: &mut TestAppContext) {
        cx.update(|cx| LayoutDirection::Rtl.set_global(cx));
        let mut cx = open_bar(true, None, cx);
        assert_eq!(content_start(&mut cx), TITLE_BAR_LEFT_PADDING);
        enter_fullscreen(&mut cx);
        assert_eq!(content_start(&mut cx), px(0.));
    }

    /// Linux lays the title bar out physically: the start controls stay on the
    /// left in right-to-left too, so the fullscreen inset belongs on that side.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn fullscreen_adds_the_inset_after_the_start_controls_in_rtl(cx: &mut TestAppContext) {
        cx.update(|cx| LayoutDirection::Rtl.set_global(cx));
        let mut cx = open_bar(true, None, cx);
        assert_eq!(content_start(&mut cx), TITLE_BAR_LEFT_PADDING);
        enter_fullscreen(&mut cx);
        let inset = cx.update(|window, _| rems(0.75).to_pixels(window.rem_size()));
        assert_eq!(content_start(&mut cx), TITLE_BAR_LEFT_PADDING + inset);
    }

    /// Linux keeps the fullscreen inset on the drag area, after its start controls.
    #[cfg(not(target_os = "linux"))]
    #[gpui::test]
    fn a_set_padding_covers_the_fullscreen_inset(cx: &mut TestAppContext) {
        let mut cx = open_bar(false, Some(px(8.)), cx);
        assert_eq!(content_start(&mut cx), px(8.));
        enter_fullscreen(&mut cx);
        assert_eq!(content_start(&mut cx), px(8.));
    }

    #[test]
    fn test_title_bar_builder() {
        assert!(TitleBar::new().window_controls);
        assert!(!TitleBar::new().window_controls(false).window_controls);
    }

    #[test]
    fn test_default_title_bar_background() {
        let title_bar = Hsla::black();
        let background = Hsla::white();

        assert_eq!(
            default_title_bar_background(title_bar, background),
            linear_gradient(
                180.,
                linear_color_stop(
                    Hsla::from(Rgba {
                        r: 0.45,
                        g: 0.45,
                        b: 0.45,
                        a: 1.,
                    }),
                    0.,
                ),
                linear_color_stop(title_bar, 1.),
            )
        );
    }
}
