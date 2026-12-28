//! Safe entry points for the small, layout-sensitive adapter compiled against
//! this checkout's pinned official Luau VM headers.

use mlua::{Function, Lua};

unsafe extern "C" {
    fn rove_vm_closures_install(state: *mut mlua::ffi::lua_State);
    fn rove_vm_closures_mark(state: *mut mlua::ffi::lua_State, index: i32);
    fn rove_vm_name_unnamed(state: *mut mlua::ffi::lua_State, index: i32);
    fn rove_vm_set_cname(state: *mut mlua::ffi::lua_State, index: i32, name: *const std::ffi::c_char);
    fn rove_vm_name_aliases(state: *mut mlua::ffi::lua_State, index: i32);
    fn rove_vm_make_task_wait(state: *mut mlua::ffi::lua_State);
    fn rove_vm_make_register_then_yield(state: *mut mlua::ffi::lua_State, index: i32, name: *const std::ffi::c_char);
    fn rove_vm_wrap_builtin(state: *mut mlua::ffi::lua_State, index: i32, name: *const std::ffi::c_char);
    fn rove_vm_wrap_builtin_hidden(state: *mut mlua::ffi::lua_State, index: i32, name: *const std::ffi::c_char);
    fn rove_vm_wrap_builtin_checked(state: *mut mlua::ffi::lua_State, index: i32, check: i32, name: *const std::ffi::c_char);
    fn rove_vm_coroutines_wrap(state: *mut mlua::ffi::lua_State);
    fn rove_vm_set_thread_ended(hook: Option<unsafe extern "C" fn(*mut mlua::ffi::lua_State, std::ffi::c_int)>);
    fn rove_vm_trampoline_hidden(state: *mut mlua::ffi::lua_State);
    fn rove_vm_trampoline_frame(state: *mut mlua::ffi::lua_State);
    fn rove_vm_make_trampoline_entry(state: *mut mlua::ffi::lua_State);
}

/// Have the VM glue report every coroutine that ends out of the scheduler's
/// sight: one that finished or failed under a script's `coroutine.resume` or
/// wrapped call (second argument 0) or was closed by `coroutine.close` (1).
/// One function serves every VM of the process; it runs inside the VM and
/// must not call into Luau or panic.
pub(super) fn set_thread_ended(hook: unsafe extern "C" fn(*mut mlua::ffi::lua_State, std::ffi::c_int)) {
    unsafe { rove_vm_set_thread_ended(Some(hook)) }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    unsafe {
        lua.exec_raw::<()>((), |state| rove_vm_closures_install(state))?;
    }
    Ok(())
}

pub(super) fn wrap_coroutines(lua: &Lua) -> mlua::Result<()> {
    unsafe {
        lua.exec_raw::<()>((), |state| rove_vm_coroutines_wrap(state))?;
    }
    Ok(())
}

pub(super) fn mark(lua: &Lua, function: &Function) -> mlua::Result<()> {
    unsafe {
        lua.exec_raw::<()>((function,), |state| rove_vm_closures_mark(state, -1))?;
    }
    Ok(())
}

/// Give every unnamed host function in `table` (and its library sub-tables)
/// its key as debug name, like Luau's built-ins.
pub(super) fn name_unnamed(lua: &Lua, table: mlua::Table) -> mlua::Result<()> {
    unsafe { lua.exec_raw::<()>((table,), |state| rove_vm_name_unnamed(state, -1)) }
}
pub(super) fn name_aliases(lua: &Lua, table: mlua::Table) -> mlua::Result<()> {
    unsafe { lua.exec_raw::<()>((table,), |state| rove_vm_name_aliases(state, -1)) }
}

/// A plain named C closure forwarding to a Luau-written built-in.
pub(super) fn wrap_builtin(lua: &Lua, function: Function, name: &str) -> mlua::Result<Function> {
    let name = std::ffi::CString::new(name).map_err(|_| mlua::Error::RuntimeError("name contains NUL".into()))?;
    unsafe {
        lua.exec_raw::<Function>((function,), |state| {
            rove_vm_wrap_builtin(state, -1, name.as_ptr());
            mlua::ffi::lua_remove(state, -2);
        })
    }
}

/// wrap_builtin whose Luau frame is hidden from the debug level walk, so a
/// script callback it runs (an __index on its argument) sees the native frame
/// as its caller.
pub(super) fn wrap_builtin_hidden(lua: &Lua, function: Function, name: &str) -> mlua::Result<Function> {
    let name = std::ffi::CString::new(name).map_err(|_| mlua::Error::RuntimeError("name contains NUL".into()))?;
    unsafe {
        lua.exec_raw::<Function>((function,), |state| {
            rove_vm_wrap_builtin_hidden(state, -1, name.as_ptr());
            mlua::ffi::lua_remove(state, -2);
        })
    }
}

/// Name a native function in place (its debug.info "n"), if unnamed.
pub(super) fn set_cname(lua: &Lua, function: &Function, name: &str) -> mlua::Result<()> {
    let name = std::ffi::CString::new(name).map_err(|_| mlua::Error::RuntimeError("name contains NUL".into()))?;
    unsafe {
        lua.exec_raw::<()>((function.clone(),), |state| {
            rove_vm_set_cname(state, -1, name.as_ptr());
        })
    }
}

/// wrap_builtin with a validator run first: its error, or a string it
/// returns, is raised from the named native frame.
pub(super) fn wrap_builtin_checked(lua: &Lua, function: Function, check: Function, name: &str) -> mlua::Result<Function> {
    let name = std::ffi::CString::new(name).map_err(|_| mlua::Error::RuntimeError("name contains NUL".into()))?;
    unsafe {
        lua.exec_raw::<Function>((function, check), |state| {
            rove_vm_wrap_builtin_checked(state, -2, -1, name.as_ptr());
            mlua::ffi::lua_remove(state, -2);
            mlua::ffi::lua_remove(state, -2);
        })
    }
}

/// task.wait as a native closure over the scheduler's yield marker.
/// A native built-in that calls `register` with its arguments and then
/// yields; the thread's resume values are its results (RBXScriptSignal:Wait).
pub(super) fn register_then_yield(lua: &Lua, register: Function, name: &str) -> mlua::Result<Function> {
    let name = std::ffi::CString::new(name).map_err(|_| mlua::Error::RuntimeError("name contains NUL".into()))?;
    unsafe {
        lua.exec_raw::<Function>((register,), |state| {
            rove_vm_make_register_then_yield(state, -1, name.as_ptr());
            mlua::ffi::lua_remove(state, -2);
        })
    }
}

pub(super) fn make_task_wait(lua: &Lua, marker: mlua::Value) -> mlua::Result<Function> {
    unsafe { lua.exec_raw::<Function>((marker,), |state| rove_vm_make_task_wait(state)) }
}

/// `trampoline_call`: wrap `target` in the hidden forwarding closure so the
/// forged frame chain can call it with the target's own frame hidden.
pub(super) fn trampoline_hidden(lua: &Lua, target: Function) -> mlua::Result<Function> {
    unsafe { lua.exec_raw::<Function>((target,), |state| rove_vm_trampoline_hidden(state)) }
}

/// `trampoline_call`: build one forged frame that forwards all its varargs to
/// `forward_to` while reporting the forged source/name/line/arity to the debug
/// library.
#[allow(clippy::too_many_arguments)]
pub(super) fn trampoline_frame(
    lua: &Lua,
    forward_to: Function,
    source: Option<String>,
    debugname: Option<String>,
    linedefined: i32,
    currentline: i32,
    numparams: i32,
    is_vararg: bool,
) -> mlua::Result<Function> {
    unsafe {
        lua.exec_raw::<Function>(
            (forward_to, source, debugname, linedefined, currentline, numparams, is_vararg),
            |state| rove_vm_trampoline_frame(state),
        )
    }
}

/// `trampoline_call`: wrap the Rust `prepare` closure in the yieldable C entry
/// closure that runs the forged chain inline on the caller's thread. The entry
/// becomes `trampoline_call`'s script-visible function, so a yielding target can
/// suspend the caller the way any yield does (the chain cannot yield across a
/// plain mlua Rust closure, which is why the entry must be a native closure with
/// a continuation).
pub(super) fn make_trampoline_entry(lua: &Lua, prepare: Function) -> mlua::Result<Function> {
    unsafe { lua.exec_raw::<Function>((prepare,), |state| rove_vm_make_trampoline_entry(state)) }
}
