//! `trampoline_call(target, callstack, options?) -> (ok, ...)`
//! (sUNC-Utilities/docs#95).
//!
//! Calls `target` with a forged call stack so that, inside `target`, both
//! Rove's `debug.getinfo(level)` and the native `debug.info(level)` report the
//! forged source / name / line / arity of `callstack[level]`, `getfenv(level)`
//! sees the forged environment, and the identity / caller / script oracles read
//! the forged `options`. The forged frames are REAL Luau frames built by
//! `vm_closures::trampoline_frame` (the proven `hookfunction` forwarding
//! layout), which is the only way native `debug.info` — preserved from the real
//! debug table — agrees.
//!
//! `target` runs INLINE on the caller's own running thread: the forged frames
//! are pushed on top of the caller's real stack, so `coroutine.running()` and
//! thread identity inside `target` are the caller's, a yielding target (task.
//! wait, coroutine.yield, a yielding remote) suspends the caller the way any
//! yield does, and `debug.getinfo` / `debug.traceback` climb from the forged
//! frames straight into the caller's real frames. A guard forges the caller's
//! identity/owner/script for the duration and restores it on every outcome
//! (return, Lua error, or a yield that later completes), so the caller's own
//! context is never left forged.
//!
//! The script-visible `trampoline_call` is a native closure with a continuation
//! ([`vm_closures::make_trampoline_entry`]); the inline chain cannot yield
//! across a plain mlua Rust closure, so this Rust code is the `prepare` step it
//! calls (validate, build the chain, forge the context, hand back a `restore`
//! closure) while the native entry runs the chain under a yieldable protected
//! call and shapes the `(ok, ...)` result.

use crate::rust_host::scheduler;
use crate::rust_host::world::luau_typeof;
use mlua::{Function, Lua, MultiValue, Table, Thread, Value};
use std::{cell::RefCell, rc::Rc};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// A single resolved forged frame.
struct Frame {
    source: Option<String>,
    name: Option<String>,
    linedefined: i32,
    currentline: i32,
    numparams: i32,
    is_vararg: bool,
    env: Option<Table>,
}

/// A present (non-nil) field of an entry/options table, or None.
fn field(table: &Table, key: &str) -> mlua::Result<Option<Value>> {
    let value: Value = table.raw_get(key)?;
    Ok((!value.is_nil()).then_some(value))
}

fn string_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<String>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.to_str()?.to_owned())),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (string expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

fn number_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<i32>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::Integer(i)) => Ok(Some(i as i32)),
        Some(Value::Number(n)) => Ok(Some(n as i32)),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (number expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

fn bool_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<bool>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::Boolean(b)) => Ok(Some(b)),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (boolean expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

fn table_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<Table>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::Table(t)) => Ok(Some(t)),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (table expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

fn function_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<Function>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::Function(f)) => Ok(Some(f)),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (function expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

fn thread_field(lua: &Lua, table: &Table, key: &str) -> mlua::Result<Option<Thread>> {
    match field(table, key)? {
        None => Ok(None),
        Some(Value::Thread(t)) => Ok(Some(t)),
        Some(other) => Err(err(format!(
            "invalid field '{key}' (thread expected, got {})",
            luau_typeof(lua, &other)
        ))),
    }
}

/// Resolve frame `i`: a provided `func` (or the target for frame 1) gives the
/// base source/name/line/arity; explicit entry fields override it
/// (most-specific wins); `env` defaults to the options env, then the base
/// function's environment.
fn resolve_frame(
    lua: &Lua,
    entry: &Table,
    i: usize,
    target: &Function,
    options_env: Option<&Table>,
) -> mlua::Result<Frame> {
    let base = match function_field(lua, entry, "func")? {
        Some(func) => func,
        None => target.clone(),
    };
    let info = base.info();
    let is_c = info.what == "C";
    let base_source = info.source.map(|s| s.to_string());
    let base_name = info.name.map(|s| s.to_string());
    let base_linedefined = if is_c { -1 } else { info.line_defined.unwrap_or(0) as i32 };
    let base_numparams = if is_c { 0 } else { info.num_params as i32 };
    let base_vararg = if is_c { true } else { info.is_vararg };

    let source = string_field(lua, entry, "source")?.or(base_source);
    let name = string_field(lua, entry, "name")?.or(base_name);
    let numparams = number_field(lua, entry, "numparams")?.unwrap_or(base_numparams);
    let is_vararg = bool_field(lua, entry, "is_vararg")?.unwrap_or(base_vararg);
    // `func`-provided frames still take their current line from the entry;
    // default to the definition line (or -1 for a C base).
    let currentline = number_field(lua, entry, "currentLine")?
        .or_else(|| number_field(lua, entry, "currentline").ok().flatten())
        .unwrap_or(if is_c { -1 } else { base_linedefined });
    let env = table_field(lua, entry, "env")?
        .or_else(|| options_env.cloned())
        .or_else(|| if is_c { None } else { base.environment() });
    let _ = i;
    Ok(Frame { source, name, linedefined: base_linedefined, currentline, numparams, is_vararg, env })
}

/// The non-yielding `prepare` step the native `trampoline_call` entry calls on
/// the caller's thread: validate the arguments, build the forged frame chain,
/// forge the caller thread's security context, and return `(restore, chain)`.
/// The native entry then runs `chain` under a yieldable protected call and runs
/// `restore` on every outcome. Returning the two values in that order puts
/// `restore` where the native `trampoline_finish` expects it (below the chain).
fn prepare(lua: &Lua, mut args: MultiValue) -> mlua::Result<(Function, Function)> {
    let target = match args.pop_front() {
        Some(Value::Function(f)) => f,
        None => return Err(err("missing argument #1 to 'trampoline_call' (function expected)")),
        Some(other) => {
            return Err(err(format!(
                "invalid argument #1 to 'trampoline_call' (function expected, got {})",
                luau_typeof(lua, &other)
            )))
        }
    };
    let callstack = match args.pop_front() {
        Some(Value::Table(t)) => t,
        None => return Err(err("missing argument #2 to 'trampoline_call' (table expected)")),
        Some(other) => {
            return Err(err(format!(
                "invalid argument #2 to 'trampoline_call' (table expected, got {})",
                luau_typeof(lua, &other)
            )))
        }
    };
    let options = match args.pop_front() {
        None | Some(Value::Nil) => None,
        Some(Value::Table(t)) => Some(t),
        Some(other) => {
            return Err(err(format!(
                "invalid argument #3 to 'trampoline_call' (table expected, got {})",
                luau_typeof(lua, &other)
            )))
        }
    };

    // Options.
    let (opt_identity, opt_script, opt_env, opt_thread) = match &options {
        Some(opts) => {
            let identity = number_field(lua, opts, "identity")?.map(i64::from);
            let script = field(opts, "script")?.filter(|v| !v.is_nil());
            if let Some(script) = &script {
                // Must be a Script/LocalScript/ModuleScript instance or nil.
                let ok = matches!(script, Value::UserData(_));
                if !ok {
                    return Err(err(format!(
                        "invalid field 'script' (Instance expected, got {})",
                        luau_typeof(lua, script)
                    )));
                }
            }
            let env = table_field(lua, opts, "env")?;
            let thread = thread_field(lua, opts, "thread")?;
            (identity, script, env, thread)
        }
        None => (None, None, None, None),
    };

    let n = callstack.raw_len();

    // Build the forged frame chain bottom-up. Frame 1 is the deepest forged
    // frame (nearest the target); the target's own frame is hidden so frame 1
    // is what debug.getinfo(1) sees inside the target. An empty callstack runs
    // the target directly, so frame 1 reports the target's real info.
    let runner_entry: Function = if n == 0 {
        target.clone()
    } else {
        let mut forward = super::vm_closures::trampoline_hidden(lua, target.clone())?;
        for i in 1..=n {
            let entry: Value = callstack.raw_get(i)?;
            let Value::Table(entry) = entry else {
                return Err(err(format!(
                    "invalid callstack entry #{i} (table expected, got {})",
                    luau_typeof(lua, &entry)
                )));
            };
            let frame = resolve_frame(lua, &entry, i, &target, opt_env.as_ref())?;
            let ci = super::vm_closures::trampoline_frame(
                lua,
                forward,
                frame.source,
                frame.name,
                frame.linedefined,
                frame.currentline,
                frame.numparams,
                frame.is_vararg,
            )?;
            if let Some(env) = frame.env {
                ci.set_environment(env)?;
            }
            forward = ci;
        }
        forward
    };

    // Derive the forged security context. The base is `options.thread`'s context
    // when given (Synapse/sUNC: the forged call runs as that thread for the
    // identity/caller/script oracles, while execution stays inline on the real
    // caller), otherwise the caller's own context, so an un-forged trampoline
    // reproduces the caller's context. `options.identity` overrides the identity
    // and `options.script` overrides the script (and its `script:<id>` owner).
    //
    // Both bases resolve `oth` hook threads the way the oracles do: inside a
    // hook body the caller's reported context is the original thread's, so an
    // un-forged trampoline there keeps reporting it; an `options.thread` that
    // is a hook thread reports its original's (as getscriptfromthread does).
    let caller = lua.current_thread();
    let (base_identity, base_owner, base_script) = match &opt_thread {
        Some(thread) => {
            let thread = crate::rust_host::oth::origin_of(lua, thread).unwrap_or_else(|| thread.clone());
            scheduler::context_of_thread(lua, &thread)
        }
        None => scheduler::context_of_thread(lua, &crate::rust_host::oth::effective_thread(lua)),
    };
    let identity = opt_identity.unwrap_or(base_identity);
    let (owner, script): (String, Option<Value>) = match opt_script {
        Some(script) => {
            let owner = crate::rust_host::world::instance_id(&script)
                .map(|id| format!("script:{id}"))
                .unwrap_or_default();
            (owner, Some(script))
        }
        None => (base_owner.to_string(), base_script),
    };

    // Forge the caller thread's context and hand the native entry a `restore`
    // closure that reverts it. The entry runs the chain under a yieldable
    // protected call, so a thrown error VALUE (a table, userdata, a bare string)
    // survives as a Lua value in `(false, value)` -- matching pcall's shape --
    // and a yielding target suspends the caller rather than failing.
    //
    // Everything fallible is done BEFORE the forge (the restore closure is
    // built and marked first), so an error here can never leave the caller's
    // context forged with no guard to undo it. `restore` runs on the caller's
    // thread (the native entry calls it from its own frame) and holds no
    // handle to that thread, so a caller abandoned mid-yield stays collectable.
    let slot: Rc<RefCell<Option<(scheduler::SavedContext, bool)>>> = Rc::new(RefCell::new(None));
    let restore_slot = Rc::clone(&slot);
    let restore = lua.create_function(move |lua, ()| {
        let Some((saved, oth_marked)) = restore_slot.borrow_mut().take() else {
            return Ok(());
        };
        let restored = scheduler::restore_caller_context(lua, saved);
        if oth_marked {
            crate::rust_host::oth::end_forge(lua, &lua.current_thread())?;
        }
        restored
    })?;
    super::mark_executor_closure(lua, &restore)?;

    // Inside an `oth` hook body the oracles redirect to the original thread;
    // mark the hook thread so they report the forged context while it lasts.
    let oth_marked = crate::rust_host::oth::begin_forge(lua, &caller)?;
    match scheduler::forge_caller_context(lua, identity, &owner, script) {
        Ok(saved) => *slot.borrow_mut() = Some((saved, oth_marked)),
        Err(error) => {
            if oth_marked {
                crate::rust_host::oth::end_forge(lua, &caller)?;
            }
            return Err(error);
        }
    }

    Ok((restore, runner_entry))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let prepare_fn = lua.create_function(|lua, args: MultiValue| prepare(lua, args))?;
    let function = super::vm_closures::make_trampoline_entry(lua, prepare_fn)?;
    super::mark_executor_closure(lua, &function)?;
    super::set_cname(lua, &function, "trampoline_call")?;
    lua.globals().set("trampoline_call", function)?;
    Ok(())
}

#[cfg(test)]
#[path = "trampoline_tests.rs"]
mod tests;
