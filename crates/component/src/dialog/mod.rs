mod alert_dialog;
mod content;
mod default_action;
mod description;
mod dialog;
mod dispatch_anchor;
mod entrance;
mod footer;
mod header;
mod title;

pub use alert_dialog::*;
pub use content::DialogContent;
pub(crate) use default_action::DefaultAction;
pub use description::DialogDescription;
pub use dialog::*;
pub(crate) use dispatch_anchor::DialogDispatchAnchor;
pub use entrance::DialogEntrance;
pub use footer::*;
pub use header::DialogHeader;
pub use title::DialogTitle;

/// The key context of a dialog's content, nested inside the host's `Dialog` context.
///
/// The host binds Enter to `Confirm`. A control inside the content must get
/// Enter itself, as it already gets Space and pointer clicks, so this deeper
/// context leaves the key to the focused element. An Enter that element does
/// not act on reaches the host, which confirms then.
pub(crate) const CONTENT_CONTEXT: &str = "DialogContent";

pub(crate) fn init(cx: &mut gpui::App) {
    cx.bind_keys([gpui::KeyBinding::new(
        "enter",
        gpui::NoAction,
        Some(CONTENT_CONTEXT),
    )]);
}

/// Identifies one dialog opened with [`crate::WindowExt::open_dialog`], for the
/// lifetime of its window.
///
/// Keep it to close that dialog later with [`crate::WindowExt::close_dialog_by_id`],
/// even when other dialogs have been opened above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DialogId(pub(crate) gpui::WindowId, pub(crate) usize);
