//! Host context that is valid only for the duration of one Rust → script call.
//!
//! GPUI hands out `&mut Window` and `&mut App` as borrows. Script userdata outlives
//! any borrow, so a `cx` captured during one call and used from a later timer
//! would point at a dead stack frame. [`CallScope`] turns "am I inside a legal
//! host call?" into a runtime-checkable fact: every entry point pushes a frame
//! with a fresh generation, and the script-side `cx` only carries that generation.
//! A frame may additionally [`adopt`] one earlier call's generation, which widens
//! the set of `cx` values it answers for without changing where their pointers
//! come from.
//!
//! # Safety
//!
//! The raw pointers below are sound because:
//!
//! - the script VM and GPUI's `App` are both main-thread only, so no other thread
//!   can observe the stack;
//! - frames are strictly last-in-first-out, enforced by [`CallScopeGuard`];
//! - a frame's pointers are only reachable while its guard is alive;
//! - [`with_current_app`], [`with_current`] and [`with_context`] share one
//!   runtime borrow guard, so a host callback cannot re-enter one of them while
//!   another `&mut App` / `&mut Window` reconstructed from the frame is live.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gpui::{AnyWindowHandle, App, Entity, WeakEntity, Window};

use crate::{
    engine::ShellRuntime, policy::Policy, runtime::ApplicationGeneration, view::ScriptView,
};

/// What the current host call is allowed to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopePhase {
    /// Building an element tree. May read state and register callbacks.
    Render,
    /// Handling an event. May mutate state, notify, spawn.
    Event,
    /// Resuming an async task. Same powers as [`ScopePhase::Event`].
    Task,
    /// Inside GPUI layout/prepaint, rendering one virtualized item.
    Layout,
}

impl ScopePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ScopePhase::Render => "render",
            ScopePhase::Event => "event",
            ScopePhase::Task => "task",
            ScopePhase::Layout => "layout",
        }
    }

    /// Whether this phase may request a re-render.
    pub fn allows_notify(self) -> bool {
        matches!(self, ScopePhase::Event | ScopePhase::Task)
    }
}

struct Frame {
    /// `None` for a frame that carries only authority. See [`enter_authority`].
    host: Option<HostPointers>,
    phase: Option<ScopePhase>,
    generation: u64,
    /// An earlier call this frame also answers for, if any. See [`adopt`].
    adopted: Option<u64>,
    view: Option<Entity<ScriptView>>,
    /// Whose authority this code runs under.
    ///
    /// On the frame rather than on the thread or the runtime, because that is
    /// the only place that survives an `await`: a continuation resuming later
    /// brings its own frame back, and nothing can have been swapped underneath
    /// it. See [`crate::policy`] for why the alternatives cannot be made
    /// correct.
    policy: Rc<Policy>,
    /// Which evaluated incarnation of the application owns this call.
    application: Option<Rc<ApplicationGeneration>>,
    /// The VM this call entered. Async work inherits this exact runtime.
    runtime: Weak<ShellRuntime>,
}

#[derive(Clone, Copy)]
struct HostPointers {
    window: *mut Window,
    app: *mut App,
}

/// Who a piece of retained state was created for.
pub(crate) struct Authority {
    application: Option<Rc<ApplicationGeneration>>,
    policy: Rc<Policy>,
}

thread_local! {
    static STACK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static NEXT_GENERATION: Cell<u64> = const { Cell::new(1) };
    static HOST_CONTEXT_BORROWED: Cell<bool> = const { Cell::new(false) };
    static HOST_CHANGES: Cell<u64> = const { Cell::new(0) };
}

/// How often script code was given the host to change.
///
/// Two equal answers mean that nothing between them can have notified a view:
/// that takes a `&mut App`, and every way to one counts here. The reading calls
/// ([`read_current`], [`read_context`]) hand out shared references and do not.
pub(crate) fn host_changes() -> u64 {
    HOST_CHANGES.with(Cell::get)
}

/// Counts a change the engine makes for script code with a context of its own.
pub(crate) fn note_host_change() {
    HOST_CHANGES.with(|changes| changes.set(changes.get().wrapping_add(1)));
}

struct HostContextBorrow;

impl HostContextBorrow {
    fn acquire() -> Option<Self> {
        HOST_CONTEXT_BORROWED.with(|borrowed| {
            if borrowed.replace(true) {
                None
            } else {
                Some(Self)
            }
        })
    }
}

impl Drop for HostContextBorrow {
    fn drop(&mut self) {
        HOST_CONTEXT_BORROWED.with(|borrowed| {
            let was_borrowed = borrowed.replace(false);
            debug_assert!(was_borrowed);
        });
    }
}

/// Pops the frame it owns when dropped.
pub struct CallScopeGuard {
    _private: (),
}

impl Drop for CallScopeGuard {
    fn drop(&mut self) {
        STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

/// Opens a scope. The returned generation is what the script-side `cx` carries.
pub fn enter(
    window: &mut Window,
    app: &mut App,
    phase: ScopePhase,
    view: Option<Entity<ScriptView>>,
) -> (CallScopeGuard, u64) {
    // A view carries the policy its script runs under; without one — loading a
    // module, constructing a view — the call inherits whatever the enclosing
    // frame was running under, and the outermost such call falls back to the
    // host's default.
    let policy = view
        .as_ref()
        .and_then(|view| read_current_app(|cx| view.read(cx).policy()))
        .or_else(current_policy)
        .unwrap_or_else(crate::policy::default);

    let runtime = view
        .as_ref()
        .and_then(|view| read_current_app(|cx| view.read(cx).runtime()))
        .or_else(current_runtime)
        .or_else(|| ShellRuntime::global(app));

    let application = view
        .as_ref()
        .and_then(|view| read_current_app(|cx| view.read(cx).application_generation()))
        .flatten()
        .or_else(current_application_generation);
    enter_with_runtime_opt(
        window,
        app,
        phase,
        view,
        policy,
        runtime.as_ref(),
        application,
    )
}

/// Opens a scope for a runtime that the caller already knows.
#[allow(dead_code)] // Used by the optional overlay engine and its tests.
pub fn enter_runtime(
    runtime: &Rc<ShellRuntime>,
    window: &mut Window,
    app: &mut App,
    phase: ScopePhase,
    view: Option<Entity<ScriptView>>,
) -> (CallScopeGuard, u64) {
    let policy = view
        .as_ref()
        .map(|view| view.read(app).policy())
        .or_else(current_policy)
        .unwrap_or_else(crate::policy::default);
    enter_with_runtime(runtime, window, app, phase, view, policy)
}

/// Opens a scope under a policy the caller names.
///
/// The entry points with no view yet use this: "under whose authority is this
/// code being loaded" is a question the caller answers rather than inherits.
pub fn enter_with_runtime(
    runtime: &Rc<ShellRuntime>,
    window: &mut Window,
    app: &mut App,
    phase: ScopePhase,
    view: Option<Entity<ScriptView>>,
    policy: Rc<Policy>,
) -> (CallScopeGuard, u64) {
    let application = view
        .as_ref()
        .and_then(|view| view.read(app).application_generation())
        .or_else(current_application_generation);
    enter_with_runtime_opt(window, app, phase, view, policy, Some(runtime), application)
}

/// Opens a scope owned by an explicitly selected application incarnation.
///
/// This is how the engine enters script, so it is also where promise jobs of
/// another application are run first. See [`ShellRuntime::settle_jobs_before`].
pub(crate) fn enter_with_application(
    runtime: &Rc<ShellRuntime>,
    window: &mut Window,
    app: &mut App,
    phase: ScopePhase,
    view: Option<Entity<ScriptView>>,
    policy: Rc<Policy>,
    application: Option<Rc<ApplicationGeneration>>,
) -> (CallScopeGuard, u64) {
    runtime.settle_jobs_before(application.as_ref(), &policy, phase, window, app);
    enter_with_runtime_opt(window, app, phase, view, policy, Some(runtime), application)
}

/// Rebinds the current host call to a newly evaluated application.
///
/// Module evaluation happens below an already-open host scope but before a
/// view exists. Duplicating the frame with no view prevents new top-level work
/// from inheriting the old view during reload.
pub(crate) fn enter_application(
    application: Rc<ApplicationGeneration>,
) -> Option<(CallScopeGuard, u64)> {
    let frame = STACK.with(|stack| {
        let stack = stack.borrow();
        let frame = stack.last()?;
        Some((
            frame.host,
            frame.phase,
            frame.policy.clone(),
            frame.runtime.clone(),
        ))
    })?;
    let generation = NEXT_GENERATION.with(|next| {
        let value = next.get();
        next.set(value + 1);
        value
    });
    STACK.with(|stack| {
        stack.borrow_mut().push(Frame {
            host: frame.0,
            phase: frame.1,
            generation,
            adopted: None,
            view: None,
            policy: frame.2,
            application: Some(application),
            runtime: frame.3,
        });
    });
    Some((CallScopeGuard { _private: () }, generation))
}

fn enter_with_runtime_opt(
    window: &mut Window,
    app: &mut App,
    phase: ScopePhase,
    view: Option<Entity<ScriptView>>,
    policy: Rc<Policy>,
    runtime: Option<&Rc<ShellRuntime>>,
    application: Option<Rc<ApplicationGeneration>>,
) -> (CallScopeGuard, u64) {
    let generation = NEXT_GENERATION.with(|next| {
        let value = next.get();
        next.set(value + 1);
        value
    });

    STACK.with(|stack| {
        stack.borrow_mut().push(Frame {
            host: Some(HostPointers {
                window: window as *mut Window,
                app: app as *mut App,
            }),
            phase: Some(phase),
            generation,
            adopted: None,
            view,
            policy,
            application,
            runtime: runtime.map_or_else(Weak::new, Rc::downgrade),
        })
    });

    (CallScopeGuard { _private: () }, generation)
}

/// Opens a scope that names whose authority the code runs under and nothing
/// else.
///
/// For script the host enters without a `Window`. Until the guard drops there
/// is no host call: [`with_current`], [`with_current_app`] and [`with_context`]
/// all refuse, also inside an outer call whose context they would answer with.
pub(crate) fn enter_authority(
    runtime: &Rc<ShellRuntime>,
    policy: Rc<Policy>,
    application: Option<Rc<ApplicationGeneration>>,
) -> CallScopeGuard {
    // The outer call's generation is kept so its time budget goes on counting.
    let generation = current_generation().unwrap_or_else(|| {
        NEXT_GENERATION.with(|next| {
            let value = next.get();
            next.set(value + 1);
            value
        })
    });
    STACK.with(|stack| {
        stack.borrow_mut().push(Frame {
            host: None,
            phase: None,
            generation,
            adopted: None,
            view: None,
            policy,
            application,
            runtime: Rc::downgrade(runtime),
        })
    });
    CallScopeGuard { _private: () }
}

/// Lets the innermost frame answer for an earlier call's `cx` as well as its own.
///
/// One caller: the frame a virtualized list's item renderer runs in. That
/// renderer is a closure the script wrote inside `render(cx)`, and the `cx` it
/// closed over is the render's — but GPUI calls it from inside layout, long
/// after the render frame was popped, so every helper the rows call would
/// otherwise have to be re-plumbed for lists alone. Naming the render's
/// generation here keeps that one `cx` working and leaves every other stale one
/// refused; the pointers a member reaches are still the live frame's.
///
/// `None` is a no-op, which is what a callback registered outside any host call
/// deserves.
pub(crate) fn adopt(generation: Option<u64>) {
    let Some(generation) = generation else {
        return;
    };
    STACK.with(|stack| {
        if let Some(frame) = stack.borrow_mut().last_mut() {
            frame.adopted = Some(generation);
        }
    });
}

pub fn current_runtime() -> Option<Rc<ShellRuntime>> {
    STACK.with(|stack| {
        stack
            .borrow()
            .last()
            .and_then(|frame| frame.runtime.upgrade())
    })
}

/// The generation of the innermost scope, if any.
pub fn current_generation() -> Option<u64> {
    STACK.with(|stack| stack.borrow().last().map(|frame| frame.generation))
}

/// The phase of the innermost scope, if any.
pub fn current_phase() -> Option<ScopePhase> {
    STACK.with(|stack| stack.borrow().last().and_then(|frame| frame.phase))
}

/// Runs `f` with the innermost scope's `App`, whatever its generation.
///
/// Used by conversions that need to read globals (theme tokens) while a script
/// call is in progress. Returns `None` outside any scope.
pub fn with_current_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    with_current(|_, app| f(app))
}

/// Runs `f` with the innermost scope's `Window` and `App`.
///
/// Creating a retained entity — an input's state, a tree's state — needs both,
/// and it happens while script code is running rather than at a known point in
/// the host, so the context comes from the scope stack rather than being
/// threaded through. Returns `None` outside any scope, which is the honest
/// answer for "the script asked for this from nowhere".
pub fn with_current<R>(f: impl FnOnce(&mut Window, &mut App) -> R) -> Option<R> {
    let host = STACK.with(|stack| stack.borrow().last().and_then(|frame| frame.host))?;
    let _borrow = HostContextBorrow::acquire()?;
    note_host_change();
    // SAFETY: see the module header.
    Some(f(unsafe { &mut *host.window }, unsafe { &mut *host.app }))
}

/// Runs `f` with the innermost scope's `Window` and `App`, to read only.
///
/// For whatever changes nothing: a call made this way is known not to need
/// another frame. See [`host_changes`].
pub(crate) fn read_current<R>(f: impl FnOnce(&Window, &App) -> R) -> Option<R> {
    let host = STACK.with(|stack| stack.borrow().last().and_then(|frame| frame.host))?;
    let _borrow = HostContextBorrow::acquire()?;
    // SAFETY: see the module header.
    Some(f(unsafe { &*host.window }, unsafe { &*host.app }))
}

/// [`read_current`] for what needs only the `App`.
pub(crate) fn read_current_app<R>(f: impl FnOnce(&App) -> R) -> Option<R> {
    read_current(|_, app| f(app))
}

/// The policy the innermost scope runs under, if there is one.
///
/// Every read of a grant goes through here rather than through a thread-local,
/// which is what makes two plugins in one runtime hold two different grants at
/// the same time.
pub fn current_policy() -> Option<Rc<Policy>> {
    STACK.with(|stack| stack.borrow().last().map(|frame| frame.policy.clone()))
}

/// The policy in force, falling back to the host's default outside any call.
pub fn policy() -> Rc<Policy> {
    current_policy().unwrap_or_else(crate::policy::default)
}

/// The view the innermost scope belongs to, if any.
pub fn current_view() -> Option<Entity<ScriptView>> {
    STACK.with(|stack| stack.borrow().last().and_then(|frame| frame.view.clone()))
}

/// The evaluated application incarnation the innermost call belongs to.
pub(crate) fn current_application_generation() -> Option<Rc<ApplicationGeneration>> {
    STACK.with(|stack| {
        stack
            .borrow()
            .last()
            .and_then(|frame| frame.application.clone())
    })
}

/// The authority the innermost call runs under, if there is a call.
pub(crate) fn current_authority() -> Option<Authority> {
    STACK.with(|stack| {
        stack.borrow().last().map(|frame| Authority {
            application: frame.application.clone(),
            policy: frame.policy.clone(),
        })
    })
}

/// Whether the innermost call may use state created under `authority`.
///
/// The same application may, whichever of its views is running, and so may one
/// loaded under the same policy. Anything the host does on its own may too:
/// drawing and event routing run outside a call, or in one that belongs to no
/// application.
pub(crate) fn may_use(authority: &Authority) -> bool {
    STACK.with(|stack| {
        let stack = stack.borrow();
        let Some(frame) = stack.last() else {
            return true;
        };
        match (&frame.application, &authority.application) {
            (Some(running), Some(owner)) => {
                Rc::ptr_eq(running, owner) || Rc::ptr_eq(&frame.policy, &authority.policy)
            }
            _ => true,
        }
    })
}

/// The call promise jobs were left queued by, kept so they run as that call
/// would have run them.
///
/// Holds the policy and the view weakly: jobs left behind must not keep an
/// unloaded application alive.
pub(crate) struct JobOwner {
    application: Option<Rc<ApplicationGeneration>>,
    policy: Weak<Policy>,
    view: Option<WeakEntity<ScriptView>>,
    window: Option<AnyWindowHandle>,
}

/// The innermost call as an owner of promise jobs, if there is one.
pub(crate) fn job_owner() -> Option<JobOwner> {
    let window = read_current(|window, _| window.window_handle());
    STACK.with(|stack| {
        stack.borrow().last().map(|frame| JobOwner {
            application: frame.application.clone(),
            policy: Rc::downgrade(&frame.policy),
            view: frame.view.as_ref().map(Entity::downgrade),
            window,
        })
    })
}

impl JobOwner {
    pub(crate) fn is_same(
        &self,
        application: Option<&Rc<ApplicationGeneration>>,
        policy: &Rc<Policy>,
    ) -> bool {
        is_same_application(
            (self.application.as_ref(), self.policy.as_ptr()),
            (application, Rc::as_ptr(policy)),
        )
    }

    /// Runs `drain` as this owner, in the window it was called from.
    ///
    /// When that window is closed there is no host call to offer, only the
    /// owner's authority. An application that was unloaded has no authority left
    /// either: its jobs still have to leave the queue, so they run under a
    /// policy that permits nothing.
    pub(crate) fn run(
        &self,
        runtime: &Rc<ShellRuntime>,
        window: &mut Window,
        cx: &mut App,
        drain: impl Fn(&mut Window, &mut App),
    ) {
        let policy = self.policy.upgrade().filter(|_| {
            self.application
                .as_ref()
                .is_none_or(|application| application.is_active())
        });
        let Some(policy) = policy else {
            let _guard = enter_authority(runtime, Rc::new(Policy::new()), self.application.clone());
            return drain(window, cx);
        };

        let as_owner = |window: &mut Window, cx: &mut App| {
            let (_guard, _) = enter_with_application(
                runtime,
                window,
                cx,
                ScopePhase::Task,
                self.view.as_ref().and_then(WeakEntity::upgrade),
                policy.clone(),
                self.application.clone(),
            );
            drain(window, cx);
        };
        let ran = match self.window {
            Some(handle) if handle == window.window_handle() => {
                as_owner(window, cx);
                true
            }
            Some(handle) => handle
                .update(cx, |_, window, cx| as_owner(window, cx))
                .is_ok(),
            None => false,
        };
        if !ran {
            let _guard = enter_authority(runtime, policy, self.application.clone());
            drain(window, cx);
        }
    }
}

/// Two calls belong together when they run one application incarnation. Code
/// loaded without one is told apart by its policy.
fn is_same_application(
    left: (Option<&Rc<ApplicationGeneration>>, *const Policy),
    right: (Option<&Rc<ApplicationGeneration>>, *const Policy),
) -> bool {
    match (left.0, right.0) {
        (Some(left), Some(right)) => Rc::ptr_eq(left, right),
        _ => std::ptr::eq(left.1, right.1),
    }
}

/// Whether the innermost call belongs to this application.
pub(crate) fn is_running(
    application: Option<&Rc<ApplicationGeneration>>,
    policy: &Rc<Policy>,
) -> bool {
    STACK.with(|stack| {
        stack.borrow().last().is_some_and(|frame| {
            is_same_application(
                (frame.application.as_ref(), Rc::as_ptr(&frame.policy)),
                (application, Rc::as_ptr(policy)),
            )
        })
    })
}

/// Runs `f` with the innermost scope's context, if `generation` still names a
/// live call — the innermost frame's own, or one that frame [`adopt`]ed.
///
/// A stale generation is a programming error in the script, not a host bug, so
/// it produces a descriptive error rather than a panic.
pub fn with_context<R>(
    generation: u64,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> Result<R, StaleContext> {
    let (host, _borrow) = context_of(generation)?;
    note_host_change();
    // SAFETY: see the module header. The frame is the innermost one, its guard
    // is therefore still alive, and nothing else can be holding these borrows
    // on this thread while the script is running.
    Ok(f(unsafe { &mut *host.window }, unsafe { &mut *host.app }))
}

/// [`with_context`], to read only. See [`read_current`].
pub(crate) fn read_context<R>(
    generation: u64,
    f: impl FnOnce(&Window, &App) -> R,
) -> Result<R, StaleContext> {
    let (host, _borrow) = context_of(generation)?;
    // SAFETY: as in `with_context`.
    Ok(f(unsafe { &*host.window }, unsafe { &*host.app }))
}

fn context_of(generation: u64) -> Result<(HostPointers, HostContextBorrow), StaleContext> {
    let host = STACK.with(|stack| {
        stack
            .borrow()
            .last()
            .filter(|frame| frame.generation == generation || frame.adopted == Some(generation))
            .and_then(|frame| frame.host)
    });
    host.zip(HostContextBorrow::acquire()).ok_or(StaleContext)
}

/// The script used a `cx` that belongs to a call which has already returned.
#[derive(Debug)]
pub struct StaleContext;

impl std::fmt::Display for StaleContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "cx is no longer valid: it was captured during an earlier call and used later. \
             Use cx.spawn or take cx from the callback arguments instead.",
        )
    }
}

impl std::error::Error for StaleContext {}

#[cfg(test)]
mod tests {
    use gpui::{Render, TestAppContext, VisualTestContext};

    use super::*;

    struct Empty;

    impl Render for Empty {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    #[gpui::test]
    fn host_context_access_cannot_reenter(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        let mut context = VisualTestContext::from_window(*window, cx);

        context.update(|window, cx| {
            let (_scope, generation) = enter(window, cx, ScopePhase::Task, None);
            let nested = with_current(|_, _| {
                (
                    with_current_app(|_| ()),
                    with_current(|_, _| ()),
                    with_context(generation, |_, _| ()),
                )
            });
            let Some((app, window_and_app, context)) = nested else {
                panic!("the outer host-context borrow should succeed");
            };
            assert!(app.is_none());
            assert!(window_and_app.is_none());
            assert!(context.is_err());
            assert!(
                with_current_app(|_| ()).is_some(),
                "dropping the outer borrow must allow the next access"
            );
        });
    }
}
