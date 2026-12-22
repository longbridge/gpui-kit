use anyhow::{Context as _, Result};
use gpui::{AsyncWindowContext, Context, WeakEntity, Window};

/// Updates `entity` in the window the async task was spawned in.
///
/// `WeakEntity::update_in` resolves the entity's *current* window, which is
/// the last window that read the entity while drawing. When another window
/// renders the same entity (for example to show its caret position), that
/// window is used instead and checks such as `focus_handle.is_focused(window)`
/// fail, dropping completion, hover and code action results.
pub(crate) fn update_in_task_window<T: 'static, R>(
    entity: &WeakEntity<T>,
    cx: &mut AsyncWindowContext,
    update: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
) -> Result<R> {
    let entity = entity.upgrade().context("entity released")?;
    cx.update(|window, cx| entity.update(cx, |this, cx| update(this, window, cx)))
}
