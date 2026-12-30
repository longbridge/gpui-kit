//! A native web page embedded in a script view.
//!
//! `WebViewState` owns the native webview, so the loaded page, its history and
//! its scroll position survive renders; `WebView(state)` places it in the
//! layout. A page talks to the script through `window.ipc.postMessage(text)`,
//! which arrives at `WebView.on_message`, and the script talks back through
//! `WebViewState.evaluate_script`. `WebView.on_load` reports each document
//! that finishes loading, which is when a page can first be spoken to.
//! The page sees the application theme's appearance through
//! `prefers-color-scheme`; `WebViewState.set_theme` overrides it.
//!
//! Only `http` and `https` documents load, by script or by the page's own
//! navigation: any other scheme — `file:` above all — would reach the local
//! disk or a desktop URL handler past every capability the application holds.
//!
//! A page also needs the network grant `fetch` would need to `GET` its URL.
//! The script runs code in the page and reads its replies, so showing a page
//! is network access: without the grant a WebView would read loopback and LAN
//! services the application's own `fetch` is refused. The grant is the one
//! the creating script holds, checked on every load, every navigation, every
//! script evaluation and every page message. What a page loads itself, such as
//! images, scripts and `fetch`, is the browser's and is not checked: wry has no
//! hook for it, so granting a page trusts the requests it sends.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use gpui_shell::{
    ArgumentDescriptor, ArgumentSchema, Capabilities, ComponentArgument, ComponentCallback,
    ComponentCallbackArgument, ComponentDataValue, ComponentDescriptor, ComponentMaterializer,
    ComponentPayload, ComponentRegistry, ConstructorDescriptor, MaterializeRequest,
    MethodDescriptor, RegistryError, StateDescriptor, StateMethodDescriptor, anyhow,
    gpui::{
        self, AppContext as _, Entity, IntoElement as _, ParentElement as _, Refineable as _,
        Styled as _, Task,
    },
};
use gpui_webview::WebView;

/// Events a page may queue before the script has drained them; later ones are
/// dropped with a warning rather than growing without bound.
const EVENT_QUEUE: usize = 1024;
/// The largest page message delivered to the script, in bytes.
const MESSAGE_LIMIT: usize = 1024 * 1024;

/// What the native webview reports, carried from its handlers to the script.
enum PageEvent {
    /// Text the page sent with `window.ipc.postMessage`.
    Message(String),
    /// The URL of a document that finished loading.
    Load(String),
}

/// The script listeners of the most recent render.
#[derive(Default)]
struct Listeners {
    message: Option<ComponentCallback>,
    load: Option<ComponentCallback>,
}

impl Listeners {
    fn for_event(&self, event: &PageEvent) -> Option<(ComponentCallback, &'static str)> {
        match event {
            PageEvent::Message(_) => self
                .message
                .clone()
                .map(|listener| (listener, "WebView message callback failed")),
            PageEvent::Load(_) => self
                .load
                .clone()
                .map(|listener| (listener, "WebView load callback failed")),
        }
    }
}

/// The colour scheme a page is shown in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PageTheme {
    Light,
    Dark,
    System,
}

impl PageTheme {
    fn of_app(cx: &gpui::App) -> Self {
        match gpui_base::Theme::global(cx).appearance {
            gpui_base::ThemeAppearance::Light => Self::Light,
            gpui_base::ThemeAppearance::Dark => Self::Dark,
        }
    }

    fn wry(self) -> wry::Theme {
        match self {
            Self::Light => wry::Theme::Light,
            Self::Dark => wry::Theme::Dark,
            Self::System => wry::Theme::Auto,
        }
    }
}

/// Tells the main frame's messages from those of the frames inside it.
///
/// For WebKitGTK, which gives every frame the message handler behind wry's
/// `window.ipc` and reports the top document for all of them. A script that runs
/// in the main frame only, before the page's own, puts a secret in front of each
/// message. A frame of another origin can read neither the secret nor the
/// wrapped handler.
struct MainFrameMark {
    secret: String,
    /// Set by the script's first message. Until then nothing is dropped, so an
    /// engine that refuses the wrapping keeps delivering unmarked messages.
    installed: Cell<bool>,
}

impl MainFrameMark {
    fn new() -> Self {
        use std::hash::{BuildHasher as _, RandomState};

        // OS-seeded keys: a page must not be able to work the secret out.
        let secret = (0..2u64)
            .map(|round| format!("{:016x}", RandomState::new().hash_one(round)))
            .collect();
        Self {
            secret,
            installed: Cell::new(false),
        }
    }

    /// `messageHandlers` is replaced on the prototype because `window.webkit`
    /// itself cannot be redefined.
    fn script(&self) -> String {
        const SCRIPT: &str = r#"(() => {
  const ipc = window.webkit.messageHandlers.ipc;
  const post = ipc.postMessage.bind(ipc);
  const marked = Object.freeze({ postMessage: (message) => post("SECRETm" + message) });
  Object.defineProperty(Object.getPrototypeOf(window.webkit), "messageHandlers", {
    value: Object.freeze({ ipc: marked }),
  });
  if (window.webkit.messageHandlers.ipc === marked) post("SECRETi");
})();"#;
        SCRIPT.replace("SECRET", &self.secret)
    }

    /// The message to deliver, or `None` for one that is not from the main
    /// frame's page.
    fn accept(&self, body: String) -> Option<String> {
        match body.strip_prefix(&self.secret) {
            Some("i") => {
                self.installed.set(true);
                None
            }
            Some(marked) => marked.strip_prefix('m').map(str::to_owned),
            None if self.installed.get() => {
                tracing::warn!("dropped a WebView message from a frame inside the page");
                None
            }
            None => Some(body),
        }
    }
}

/// The retained value behind a script `WebViewState`.
#[derive(Clone)]
struct WebViewHandle {
    view: Entity<WebView>,
    /// The grant of the script that created the page.
    capabilities: Rc<Capabilities>,
    listeners: Rc<RefCell<Listeners>>,
    /// The script's `set_theme`; `None` follows the application theme.
    theme: Rc<Cell<Option<PageTheme>>>,
    /// What the native page was last told, so a render only reaches it on a change.
    applied: Rc<Cell<Option<PageTheme>>>,
    _events: Rc<Task<()>>,
}

impl WebViewHandle {
    fn new(
        url: &str,
        capabilities: Capabilities,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> anyhow::Result<Self> {
        let capabilities = Rc::new(capabilities);
        let (sender, receiver) = async_channel::bounded::<PageEvent>(EVENT_QUEUE);
        let send = move |event| {
            if sender.try_send(event).is_err() {
                tracing::warn!("dropped a WebView event; the script is not keeping up");
            }
        };
        let mark = cfg!(target_os = "linux").then(MainFrameMark::new);
        let builder = wry::WebViewBuilder::new()
            // wry skips an empty script.
            .with_initialization_script(
                mark.as_ref().map(MainFrameMark::script).unwrap_or_default(),
            )
            .with_url(url)
            .with_navigation_handler({
                let capabilities = capabilities.clone();
                move |url| {
                    let allowed = may_load(&capabilities, &url);
                    if !allowed {
                        tracing::warn!(
                            "blocked a WebView navigation to `{url}`; it is not granted"
                        );
                    }
                    allowed
                }
            })
            .with_on_page_load_handler({
                let capabilities = capabilities.clone();
                let send = send.clone();
                move |event, url| {
                    if matches!(event, wry::PageLoadEvent::Finished)
                        && may_load(&capabilities, &url)
                    {
                        send(PageEvent::Load(url));
                    }
                }
            })
            .with_ipc_handler({
                let capabilities = capabilities.clone();
                move |request| {
                    // The URI is the sending document's, so a page reached
                    // past the navigation check still cannot answer. WebKitGTK
                    // only knows the top document; see `MainFrameMark`.
                    let sender = request.uri().to_string();
                    if !capabilities.may_get(&sender) {
                        tracing::warn!(
                            "dropped a WebView message from `{sender}`; it is not granted"
                        );
                        return;
                    }
                    let body = request.into_body();
                    let message = match &mark {
                        Some(mark) => mark.accept(body),
                        None => Some(body),
                    };
                    let Some(message) = message else {
                        return;
                    };
                    if message.len() > MESSAGE_LIMIT {
                        tracing::warn!(
                            "dropped a {} byte WebView message; the limit is {MESSAGE_LIMIT}",
                            message.len()
                        );
                        return;
                    }
                    send(PageEvent::Message(message));
                }
            });
        #[cfg(debug_assertions)]
        let builder = builder.with_devtools(true);
        let view = WebView::build(builder, window, cx)?;
        let view = cx.new(|_| view);

        let listeners = Rc::new(RefCell::new(Listeners::default()));
        let events = window.spawn(cx, {
            let listeners = listeners.clone();
            async move |cx| {
                // The senders live in the native webview's handlers, so the
                // loop ends when the state is released and the webview with it.
                while let Ok(event) = receiver.recv().await {
                    let Some((listener, context)) = listeners.borrow().for_event(&event) else {
                        continue;
                    };
                    let (PageEvent::Message(text) | PageEvent::Load(text)) = event;
                    let delivered = cx.update(|window, cx| {
                        listener.invoke_and_report_with(
                            context,
                            &[ComponentCallbackArgument::String(text)],
                            window,
                            cx,
                        );
                    });
                    if delivered.is_err() {
                        break;
                    }
                }
            }
        });

        let this = Self {
            view,
            capabilities,
            listeners,
            theme: Rc::default(),
            applied: Rc::default(),
            _events: Rc::new(events),
        };
        this.apply_theme(cx)?;
        Ok(this)
    }

    /// Tell the page its colour scheme if it changed: the script's choice, or
    /// the application theme's appearance.
    fn apply_theme(&self, cx: &gpui::App) -> anyhow::Result<()> {
        let theme = self.theme.get().unwrap_or_else(|| PageTheme::of_app(cx));
        if self.applied.get() != Some(theme) {
            self.view.read(cx).set_theme(theme.wry())?;
            self.applied.set(Some(theme));
        }
        Ok(())
    }
}

/// Whether the page may navigate to a document.
///
/// `about:` is allowed because the platform engines navigate to `about:blank`
/// while they set up, and it carries nothing from outside the page. Any other
/// document needs the grant `fetch` would need to `GET` it.
///
/// This answers for the engine's navigations only. What a script asks for goes
/// through [`require_url`] and [`require_page`], which let no `about:` page
/// pass: a script running in one could request any address from it.
fn may_load(capabilities: &Capabilities, url: &str) -> bool {
    url.starts_with("about:") || capabilities.may_get(url)
}

fn is_web_url(url: &str) -> bool {
    wry::http::Uri::try_from(url)
        .is_ok_and(|uri| matches!(uri.scheme_str(), Some("http" | "https")) && uri.host().is_some())
}

/// Why a page could not be created, in terms a script author can act on.
///
/// `gpui-webview`'s Linux error names the Rust call that selects X11, which a
/// script cannot make; the runtime's own window is X11 under XWayland.
fn creation_error(error: &anyhow::Error) -> String {
    let reason = format!("WebViewState could not create a webview: {error}");
    if cfg!(target_os = "linux") && error.to_string().contains("X11") {
        return format!(
            "{reason}. In a Wayland session, start gpui-shell with `WAYLAND_DISPLAY=` to run under XWayland"
        );
    }
    reason
}

fn require_url(capabilities: &Capabilities, url: &str, context: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        is_web_url(url),
        "{context} expects an http or https URL, got `{url}`"
    );
    anyhow::ensure!(
        capabilities.may_get(url),
        "{context} cannot load `{url}`; grant GET for it in capabilities.network.hosts or capabilities.network.http"
    );
    Ok(())
}

/// Refuses to run script in a page whose document is not granted, `about:`
/// pages included.
fn require_page(capabilities: &Capabilities, url: &str, context: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        capabilities.may_get(url),
        "{context} cannot run in `{url}`; it is not granted"
    );
    Ok(())
}

fn string_argument<'a>(
    arguments: &'a [ComponentDataValue],
    context: &str,
) -> anyhow::Result<&'a str> {
    match arguments {
        [ComponentDataValue::String(value)] => Ok(value),
        _ => anyhow::bail!("{context} expects one string"),
    }
}

fn state_methods() -> Vec<StateMethodDescriptor> {
    vec![
        StateMethodDescriptor::new::<WebViewHandle>(
            "load_url",
            "(url: string): void",
            |state, arguments, _, cx| {
                let url = string_argument(arguments, "WebViewState.load_url")?;
                require_url(&state.capabilities, url, "WebViewState.load_url")?;
                state.view.read(cx).raw().load_url(url)?;
                Ok(ComponentDataValue::Null)
            },
        ),
        StateMethodDescriptor::new::<WebViewHandle>("url", "(): string", |state, _, _, cx| {
            Ok(ComponentDataValue::String(state.view.read(cx).raw().url()?))
        })
        .with_readonly(true),
        StateMethodDescriptor::new::<WebViewHandle>("back", "(): void", |state, _, _, cx| {
            state.view.update(cx, |view, _| view.back())?;
            Ok(ComponentDataValue::Null)
        }),
        StateMethodDescriptor::new::<WebViewHandle>("forward", "(): void", |state, _, _, cx| {
            state.view.update(cx, |view, _| view.forward())?;
            Ok(ComponentDataValue::Null)
        }),
        StateMethodDescriptor::new::<WebViewHandle>("reload", "(): void", |state, _, _, cx| {
            state.view.read(cx).raw().reload()?;
            Ok(ComponentDataValue::Null)
        }),
        StateMethodDescriptor::new::<WebViewHandle>(
            "set_zoom",
            "(zoom: number): void",
            |state, arguments, _, cx| {
                let zoom = match arguments {
                    [ComponentDataValue::Number(zoom)] if zoom.is_finite() && *zoom > 0.0 => *zoom,
                    _ => anyhow::bail!(
                        "WebViewState.set_zoom expects a positive number, where 1 is the page's natural size"
                    ),
                };
                state.view.read(cx).set_zoom(zoom)?;
                Ok(ComponentDataValue::Null)
            },
        ),
        StateMethodDescriptor::new::<WebViewHandle>("zoom", "(): number", |state, _, _, cx| {
            Ok(ComponentDataValue::Number(state.view.read(cx).zoom()))
        })
        .with_readonly(true),
        StateMethodDescriptor::new::<WebViewHandle>(
            "set_theme",
            "(theme: \"auto\" | \"light\" | \"dark\" | \"system\"): void",
            |state, arguments, _, cx| {
                let theme = match string_argument(arguments, "WebViewState.set_theme")? {
                    "auto" => None,
                    "light" => Some(PageTheme::Light),
                    "dark" => Some(PageTheme::Dark),
                    "system" => Some(PageTheme::System),
                    other => anyhow::bail!(
                        "WebViewState.set_theme expects \"auto\", \"light\", \"dark\" or \"system\", got `{other}`"
                    ),
                };
                state.theme.set(theme);
                state.apply_theme(cx)?;
                Ok(ComponentDataValue::Null)
            },
        ),
        StateMethodDescriptor::new::<WebViewHandle>(
            "evaluate_script",
            "(script: string): void",
            |state, arguments, _, cx| {
                let script = string_argument(arguments, "WebViewState.evaluate_script")?;
                let page = state.view.read(cx).raw();
                let url = page.url()?;
                require_page(&state.capabilities, &url, "WebViewState.evaluate_script")?;
                page.evaluate_script(script)?;
                Ok(ComponentDataValue::Null)
            },
        ),
    ]
}

#[derive(Clone)]
enum Op {
    Message(ComponentArgument),
    Load(ComponentArgument),
}

struct Materializer;
impl ComponentMaterializer for Materializer {
    fn materialize(&self, mut request: MaterializeRequest<'_>) -> anyhow::Result<gpui::AnyElement> {
        let argument = request
            .payload()
            .downcast_ref::<ComponentArgument>()
            .ok_or_else(|| anyhow::anyhow!("WebView received an incompatible payload"))?
            .clone();
        anyhow::ensure!(
            request.children_len() == 0,
            "WebView does not accept children"
        );
        let mut listeners = Listeners::default();
        for op in request
            .methods()
            .filter_map(|method| method.payload().downcast_ref::<Op>())
        {
            match op {
                Op::Message(callback) => {
                    listeners.message = Some(request.resolve_callback(callback)?)
                }
                Op::Load(callback) => listeners.load = Some(request.resolve_callback(callback)?),
            }
        }
        let handle = request.with_state::<WebViewHandle, _>(&argument, |state| {
            // A render that drops a listener stops its delivery rather than
            // keeping one from a snapshot that no longer exists.
            *state.listeners.borrow_mut() = listeners;
            state.clone()
        })?;
        // A theme switch re-renders the window, so following the application
        // theme needs no subscription of its own.
        request.with_window_app(|_, cx| handle.apply_theme(cx))?;
        let state = handle.view;
        let mut container = gpui::div().child(state);
        container.style().refine(&request.take_style());
        Ok(container.into_any_element())
    }
}

pub(super) fn register(registry: &mut ComponentRegistry) -> Result<(), RegistryError> {
    registry.register_state(
        StateDescriptor::new(
            "WebViewState",
            "WebViewState",
            vec![ArgumentDescriptor::new("url", ArgumentSchema::String)],
            |args, window, cx| match args {
                [ComponentArgument::String(url)] => {
                    let capabilities = gpui_shell::current_capabilities();
                    require_url(&capabilities, url, "WebViewState")
                        .map_err(|error| error.to_string())?;
                    WebViewHandle::new(url, capabilities, window, cx)
                        .map(|state| Box::new(state) as _)
                        .map_err(|error| creation_error(&error))
                }
                _ => Err("WebViewState expects one http or https URL".into()),
            },
        )
        .with_methods(state_methods())
        .with_documentation(
            "A retained native web page loaded from an http or https URL. The application needs the network grant `fetch` would need to GET each page it shows; what a page loads itself is not checked, so show only pages you trust. The page posts text to the script with `window.ipc.postMessage(text)`.",
        ),
    )?;
    registry.register(
        ComponentDescriptor::new("WebView", Arc::new(Materializer))
            .with_constructors(vec![ConstructorDescriptor::new(
                "WebView",
                vec![ArgumentDescriptor::new("state", ArgumentSchema::Entity("WebViewState"))],
                |args| match args {
                    [argument @ ComponentArgument::Entity { .. }] => {
                        Ok(ComponentPayload::new(argument.clone()))
                    }
                    _ => Err("WebView expects one WebViewState".into()),
                },
            )])
            .with_methods(vec![
                MethodDescriptor::new(
                    "on_message",
                    vec![ArgumentDescriptor::new(
                        "listener",
                        ArgumentSchema::Callback("(message: string, cx: Context) => void"),
                    )],
                    |args| match args {
                        [argument @ ComponentArgument::Callback(_)] => {
                            Ok(ComponentPayload::new(Op::Message(argument.clone())))
                        }
                        _ => Err("WebView.on_message expects a listener".into()),
                    },
                )
                .with_documentation(
                    "Receives the text a page sends with `window.ipc.postMessage(text)`. Check it before acting on it.",
                ),
                MethodDescriptor::new(
                    "on_load",
                    vec![ArgumentDescriptor::new(
                        "listener",
                        ArgumentSchema::Callback("(url: string, cx: Context) => void"),
                    )],
                    |args| match args {
                        [argument @ ComponentArgument::Callback(_)] => {
                            Ok(ComponentPayload::new(Op::Load(argument.clone())))
                        }
                        _ => Err("WebView.on_load expects a listener".into()),
                    },
                )
                .with_documentation(
                    "Receives the URL of each document that finishes loading, whether the script or the page navigated.",
                ),
            ])
            .with_documentation(
                "Places a WebViewState's page in the layout. Shell style sizes it; children are rejected. The native page draws above GPUI content it overlaps on Windows, and on Linux needs an X11 or XWayland window.",
            ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_page_is_told_from_the_frames_inside_it() {
        let mark = MainFrameMark::new();
        let other = MainFrameMark::new();
        assert_ne!(mark.secret, other.secret);
        assert!(!mark.script().contains("SECRET"));

        let sent = |text: &str| format!("{}{text}", mark.secret);
        // An engine the script did not work on keeps its messages.
        assert_eq!(mark.accept("plain".into()).as_deref(), Some("plain"));

        assert_eq!(mark.accept(sent("i")), None);
        assert_eq!(mark.accept(sent("mhello")).as_deref(), Some("hello"));
        assert_eq!(mark.accept(sent("m")).as_deref(), Some(""));
        assert_eq!(mark.accept("mhello".into()), None);
        assert_eq!(mark.accept(format!("{}mhello", other.secret)), None);
    }

    #[test]
    fn only_granted_web_documents_load() {
        let capabilities =
            Capabilities::new().network_hosts(["gpui-kit.com".to_owned(), "localhost".to_owned()]);
        for allowed in [
            "https://gpui-kit.com",
            "http://localhost:3000/index.html",
            "about:blank",
        ] {
            assert!(may_load(&capabilities, allowed), "refused {allowed}");
        }
        for denied in [
            "",
            "gpui-kit.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<p>x</p>",
            "mailto:me@example.com",
            "https://",
            "http://127.0.0.1:8080/admin",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            assert!(!may_load(&capabilities, denied), "accepted {denied}");
        }
    }

    #[test]
    fn a_page_without_a_network_grant_does_not_load() {
        let error =
            require_url(&Capabilities::new(), "https://gpui-kit.com", "WebViewState").unwrap_err();
        assert!(error.to_string().contains("capabilities.network"));

        let error =
            require_url(&Capabilities::new(), "file:///etc/passwd", "WebViewState").unwrap_err();
        assert!(error.to_string().contains("http or https"));
    }

    /// The engine may pass through `about:blank`, but a script that could load
    /// it and run code there would reach any address without a grant.
    #[test]
    fn a_script_cannot_use_an_about_page() {
        let capabilities = Capabilities::new().network_hosts(["gpui-kit.com".to_owned()]);
        for url in ["about:blank", "about:srcdoc", "ABOUT:blank"] {
            assert!(
                require_url(&capabilities, url, "WebViewState").is_err(),
                "loaded {url}"
            );
            assert!(
                require_page(&capabilities, url, "WebViewState").is_err(),
                "ran in {url}"
            );
        }
        require_url(&capabilities, "https://gpui-kit.com", "WebViewState").unwrap();
        require_page(&capabilities, "https://gpui-kit.com/docs", "WebViewState").unwrap();
    }
}
