mod alert_dialog;
mod content;
mod description;
mod dialog;
mod dispatch_anchor;
mod entrance;
mod footer;
mod header;
mod title;

pub use alert_dialog::*;
pub use content::DialogContent;
pub use description::DialogDescription;
pub use dialog::*;
pub(crate) use dispatch_anchor::DialogDispatchAnchor;
pub use entrance::DialogEntrance;
pub use footer::*;
pub use header::DialogHeader;
pub use title::DialogTitle;

/// Identifies one dialog opened with [`crate::WindowExt::open_dialog`], for the
/// lifetime of its window.
///
/// Keep it to close that dialog later with [`crate::WindowExt::close_dialog_by_id`],
/// even when other dialogs have been opened above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DialogId(pub(crate) gpui::WindowId, pub(crate) usize);
