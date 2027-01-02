use std::{rc::Rc, time::Duration};

use gpui::{
    App, ClipboardItem, ElementId, IntoElement, RenderOnce, SharedString, Task, Window,
    prelude::FluentBuilder,
};
use rust_i18n::t;

use crate::{
    IconName, Sizable, Size,
    button::{Button, ButtonVariants as _},
};

/// An element that provides clipboard copy functionality.
#[derive(IntoElement)]
pub struct Clipboard {
    id: ElementId,
    value: SharedString,
    value_fn: Option<Rc<dyn Fn(&mut Window, &mut App) -> SharedString>>,
    on_copied: Option<Rc<dyn Fn(SharedString, &mut Window, &mut App)>>,
    label: Option<SharedString>,
    tooltip_text: Option<SharedString>,
    tooltip_show_delay: Option<Duration>,
    accessibility_label: Option<SharedString>,
    accessibility_id: Option<SharedString>,
    outline: bool,
    size: Size,
}

impl Sizable for Clipboard {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Clipboard {
    /// Create a new Clipboard element with the given ID.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            value: SharedString::default(),
            value_fn: None,
            on_copied: None,
            label: None,
            tooltip_text: None,
            tooltip_show_delay: None,
            accessibility_label: None,
            accessibility_id: None,
            outline: false,
            size: Size::XSmall,
        }
    }

    /// Set visible text for the clipboard button.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set tooltip text for the clipboard button.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip_text = Some(tooltip.into());
        self
    }

    /// Overrides how long the pointer must rest before the tooltip shows.
    ///
    /// Defaults to [`gpui_base::TooltipDefaults::show_delay`].
    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.tooltip_show_delay = Some(delay);
        self
    }

    /// Set the name a screen reader announces. Defaults to the localized "Copy".
    ///
    /// The clipboard button shows only an icon, so it has no visible label to
    /// read, and its tooltip is a hint rather than a name.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Sets the author-provided identifier exposed to accessibility clients (AXIdentifier on macOS, AutomationId on Windows, AT-SPI id on Linux).
    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    /// Draw the button with an outline, as [`Button::outline`] does. Defaults to a ghost button.
    pub fn outline(mut self) -> Self {
        self.outline = true;
        self
    }

    /// Set the value for copying to the clipboard. Default is an empty string.
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = value.into();
        self
    }

    /// Set the value of the clipboard to the result of the given function. Default is None.
    ///
    /// When used this, the copy value will use the result of the function.
    pub fn value_fn(
        mut self,
        value: impl Fn(&mut Window, &mut App) -> SharedString + 'static,
    ) -> Self {
        self.value_fn = Some(Rc::new(value));
        self
    }

    /// Set a callback to be invoked when the content is copied to the clipboard.
    pub fn on_copied<F>(mut self, handler: F) -> Self
    where
        F: Fn(SharedString, &mut Window, &mut App) + 'static,
    {
        self.on_copied = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Clipboard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| ClipboardState::default());

        let value = self.value.clone();
        let clipboard_id = self.id.clone();
        let copied = state.read(cx).copied;
        let value_fn = self.value_fn.clone();
        let accessibility_label = self
            .accessibility_label
            .or_else(|| self.label.is_none().then(|| t!("Copy").into()));

        Button::new(clipboard_id)
            .icon(if copied {
                IconName::Check
            } else {
                IconName::Copy
            })
            .when_some(self.label, |this, label| this.label(label))
            .map(|this| {
                if self.outline {
                    this.outline()
                } else {
                    this.ghost()
                }
            })
            .with_size(self.size)
            .when_some(self.tooltip_text, |this, text| this.tooltip(text))
            .when_some(self.tooltip_show_delay, |this, delay| {
                this.tooltip_show_delay(delay)
            })
            .when_some(accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .when_some(self.accessibility_id, |this, id| this.accessibility_id(id))
            .on_click({
                let on_copied = self.on_copied.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    let value = value_fn
                        .as_ref()
                        .map(|f| f(window, cx))
                        .unwrap_or_else(|| value.clone());
                    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                    state.update(cx, |state, cx| {
                        state.copied = true;
                        // Replaces the timer of an earlier copy, which would take
                        // the check mark of this one away too soon.
                        state.reset = cx.spawn(async move |state, cx| {
                            cx.background_executor().timer(Duration::from_secs(2)).await;
                            _ = state.update(cx, |state, cx| {
                                state.copied = false;
                                cx.notify();
                            });
                        });
                        cx.notify();
                    });

                    if let Some(on_copied) = &on_copied {
                        on_copied(value, window, cx);
                    }
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clipboard_builder() {
        let clipboard = Clipboard::new("copy").label("Copy value");

        assert_eq!(clipboard.label.as_deref(), Some("Copy value"));
        assert_eq!(clipboard.accessibility_label, None);

        let clipboard = clipboard.accessibility_label("Copy current value");
        assert_eq!(
            clipboard.accessibility_label.as_deref(),
            Some("Copy current value")
        );
        assert_eq!(clipboard.label.as_deref(), Some("Copy value"));

        assert!(!clipboard.outline);
        assert!(clipboard.outline().outline);
    }

    /// The value can change while the check mark still shows, and copying it
    /// then works like the first time.
    #[gpui::test]
    fn copies_again_while_the_check_mark_shows(cx: &mut gpui::TestAppContext) {
        use gpui::{
            Context, InteractiveElement as _, Modifiers, ParentElement as _, Render,
            StatefulInteractiveElement as _, Styled as _, div, point, px,
        };

        struct Row {
            value: &'static str,
            clicks: usize,
        }
        impl Render for Row {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("row")
                    .size_full()
                    .on_click(cx.listener(|this, _, _, _| this.clicks += 1))
                    .child(Clipboard::new("copy").value(self.value))
            }
        }

        cx.update(crate::init);
        let (row, cx) = cx.add_window_view(|_, _| Row {
            value: "first",
            clicks: 0,
        });
        let copy = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_click(point(px(6.), px(6.)), Modifiers::default());
            cx.read_from_clipboard().and_then(|item| item.text())
        };
        assert_eq!(copy(cx).as_deref(), Some("first"));
        row.update(cx, |row, cx| {
            row.value = "second";
            cx.notify();
        });
        assert_eq!(copy(cx).as_deref(), Some("second"));
        // Nor does the press go to the row the button is in.
        row.read_with(cx, |row, _| assert_eq!(row.clicks, 0));
    }

    /// `Clipboard` names itself `t!("Copy")` when it has no visible label.
    /// A missing catalog entry leaves the raw key as the name a screen reader
    /// announces, so the key has to exist in every shipped locale.
    #[test]
    fn the_default_accessible_name_exists_in_every_locale() {
        let backend = crate::_rust_i18n_backend();
        let locales = backend.available_locales();
        assert!(
            locales.len() > 1,
            "expected the shipped locales: {locales:?}"
        );
        for locale in locales {
            assert!(
                backend.translate(&locale, "Copy").is_some(),
                "no Copy label for {locale}"
            );
        }
    }
}

#[doc(hidden)]
struct ClipboardState {
    copied: bool,
    /// Takes the check mark away again.
    reset: Task<()>,
}

impl Default for ClipboardState {
    fn default() -> Self {
        Self {
            copied: false,
            reset: Task::ready(()),
        }
    }
}
