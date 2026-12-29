//! The one dispatcher of thread births and resumes to the engine tracers
//! (the env logger now; the script debugger joins it on merge), DESIGN §3.6.
//! The scheduler calls only this. Each tracer's entry is one `Cell<bool>`
//! load when it is off. Thread frees are seen by the VM itself
//! (luaE_freethread -> rove_envlog_freethread), synchronously, before the
//! address can be handed out again.
use mlua::{Function, Lua, MultiValue, Thread};

/// Whether any tracer is on (one load, the scheduler's fast path).
#[inline]
pub(crate) fn active() -> bool {
    super::envlog::active()
}

/// The scheduler made `child` to run `function` for `parent` (the creator
/// or the running thread), before its first resume.
#[inline]
pub(crate) fn on_enqueue(lua: &Lua, parent: &Thread, child: &Thread, function: &Function) {
    if super::envlog::active() {
        super::envlog::on_enqueue(lua, parent, child, function);
    }
}

/// After the scheduler resumed `thread` (any outcome).
#[inline]
pub(crate) fn after_resume(lua: &Lua, thread: &Thread, result: &mlua::Result<MultiValue>) {
    if super::envlog::active() {
        super::envlog::after_resume(lua, thread, result);
    }
}
