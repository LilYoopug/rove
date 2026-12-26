use rove_runtime_sys::mlua::{
    AnyUserData, Error, LightUserData, Lua, MetaMethod, Result, Table, UserData, UserDataFields, UserDataMethods,
    UserDataRef, Value, VmState,
};
use std::ffi::c_void;
use std::time::Duration;

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

unsafe extern "C" fn test_alloc(
    _: *mut c_void,
    ptr: *mut c_void,
    _: usize,
    size: usize,
) -> *mut c_void {
    if size == 0 {
        unsafe { free(ptr) };
        std::ptr::null_mut()
    } else if ptr.is_null() {
        unsafe { malloc(size) }
    } else {
        unsafe { realloc(ptr, size) }
    }
}

#[test]
fn raw_vm_state_create_and_close() {
    eprintln!("probe: raw lua_newstate");
    let state = unsafe { rove_runtime_sys::ffi::lua_newstate(test_alloc, std::ptr::null_mut()) };
    eprintln!("probe: raw state = {state:p}");
    assert!(!state.is_null());
    unsafe { rove_runtime_sys::ffi::lua_close(state) };
}

#[test]
fn rust_ffi_layout_matches_pinned_vm_headers() {
    rove_runtime_sys::verify_abi().expect("Rust FFI and VM public ABI match");
}

#[test]
fn mlua_flag_adapter_links_and_rejects_unknown_flags() {
    // This lookup does not mutate the global registry, so it is also safe when
    // the other VM tests run concurrently. MSVC links this API even if unused.
    assert!(Lua::set_fflag("RoveNonexistentFlagForAbiTest", false).is_err());
    assert!(Lua::set_fflag("invalid\0flag", true).is_err());
}

#[test]
fn compiler_emits_bytecode_for_text() {
    let bytecode = unsafe { rove_runtime_sys::ffi::luau_compile(b"return 42", Default::default()) };
    assert!(!bytecode.is_empty());
    // Vendor Luau targets 13 and accepts up to 14 (Bytecode.h LBC_VERSION_TARGET /
    // LBC_VERSION_MAX). Windows CI emits 14 while other tests in this binary set
    // compiler flags concurrently; both are valid vendor bytecode.
    assert!(
        (13..=14).contains(&bytecode[0]),
        "compiled bytecode version {} is outside vendor Luau's 13..=14",
        bytecode[0]
    );
    assert!(unsafe {
        rove_runtime_sys::ffi::luaL_isbytecode(bytecode.as_ptr().cast(), bytecode.len())
    });
}

#[derive(Clone, Copy)]
struct BoxedValue(i64);

impl UserData for BoxedValue {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("get", |_, this, ()| Ok(this.0));
    }
}

#[test]
fn official_vm_runs_source_and_lua_callback_and_userdata() -> Result<()> {
    let lua = Lua::new();
    lua.globals().set("native_value", BoxedValue(41))?;
    let callback = lua.create_function(|_, value: i64| Ok(value + 1))?;
    lua.globals().set("native_add", callback)?;
    let got: (i64, String) = lua
        .load("return native_add(native_value:get()), 'official-luau'")
        .eval()?;
    assert_eq!(got, (42, "official-luau".to_owned()));
    Ok(())
}

/// A userdata type wider than `BoxedValue`, with every kind of member, for
/// the metatable-swap test below.
struct Wide {
    values: [f64; 16],
    name: String,
}

impl UserData for Wide {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "Wide");
        fields.add_field_method_get("first", |_, this| Ok(this.values[0]));
        fields.add_field_method_get("name", |_, this| Ok(this.name.clone()));
        fields.add_field_method_set("first", |_, this, value: f64| {
            this.values[0] = value;
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("sum", |_, this, ()| Ok(this.values.iter().sum::<f64>()));
        methods.add_method_mut("grow", |_, this, ()| {
            this.name.push_str("++");
            Ok(this.name.len())
        });
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(this.name.clone()));
        methods.add_meta_method(MetaMethod::Len, |_, this, ()| Ok(this.name.len()));
        methods.add_meta_method(MetaMethod::Concat, |_, this, _: Value| Ok(this.name.clone()));
        methods.add_meta_method(MetaMethod::Unm, |_, this, ()| Ok(-this.values[0]));
        methods.add_meta_method(MetaMethod::Call, |_, this, ()| Ok(this.values[1]));
        methods.add_meta_method(MetaMethod::Lt, |_, this, other: AnyUserData| {
            Ok(other.borrow::<Wide>().map(|o| this.values[0] < o.values[0]).unwrap_or(false))
        });
        methods.add_meta_method(MetaMethod::Eq, |_, this, other: AnyUserData| {
            Ok(other.borrow::<Wide>().map(|o| o.name == this.name).unwrap_or(false))
        });
        methods.add_meta_function(MetaMethod::Add, |_, (a, b): (UserDataRef<Wide>, UserDataRef<Wide>)| {
            Ok(a.values[0] + b.values[0])
        });
    }
}

/// getrawmetatable and setrawmetatable, as executors give scripts them.
fn raw_metatable_functions(lua: &Lua) -> Result<()> {
    use rove_runtime_sys::ffi;
    let get = lua.create_function(|lua, value: Value| unsafe {
        lua.exec_raw::<Value>((value,), |state| {
            if ffi::lua_getmetatable(state, -1) == 0 {
                ffi::lua_pushnil(state);
            }
            ffi::lua_remove(state, -2);
        })
    })?;
    let set = lua.create_function(|lua, (value, metatable): (Value, Option<Table>)| unsafe {
        lua.exec_raw::<()>((value, metatable), |state| {
            ffi::lua_setmetatable(state, -2);
            ffi::lua_pop(state, 1);
        })
    })?;
    lua.globals().set("getrawmetatable", get)?;
    lua.globals().set("setrawmetatable", set)?;
    Ok(())
}

#[test]
fn a_userdata_types_metatable_on_any_other_value_raises_instead_of_reading_it() -> Result<()> {
    let lua = Lua::new();
    raw_metatable_functions(&lua)?;
    let wide = || Wide { values: [1.0; 16], name: "wide".to_owned() };
    lua.globals().set("wide", wide())?;
    lua.globals().set("boxed", BoxedValue(41))?;
    let taken = lua.create_userdata(wide())?;
    lua.globals().set("taken", taken.clone())?;
    let mut light_target = 0u64;
    lua.globals().set("light", LightUserData(&mut light_target as *mut u64 as *mut c_void))?;
    let (uses, errors, messages): (i64, i64, Vec<String>) = lua
        .load(
            r#"
            local mt = getrawmetatable(wide)
            local uses, errors = 0, 0
            local function try(f, ...)
                uses += 1
                local ok = pcall(f, ...)
                if not ok then errors += 1 end
            end
            local function exercise(w)
                for key, fn in mt do
                    if type(fn) == "function" then
                        try(fn, w) try(fn, w, "first") try(fn, w, "sum") try(fn, w, "name")
                        try(fn, w, wide) try(fn, wide, w) try(fn, w, w) try(fn, w, "first", 2)
                    end
                end
                try(function() return w.first end) try(function() return w.name end)
                try(function() w.first = 3 end) try(function() return w:sum() end)
                try(function() return w:grow() end) try(function() return w.sum(w) end)
                try(function() return tostring(w) end) try(function() return #w end)
                try(function() return w .. "x" end) try(function() return -w end)
                try(function() return w() end) try(function() return w < wide end)
                try(function() return wide < w end) try(function() return w == wide end)
                try(function() return w + wide end) try(function() return wide + w end)
                try(function() return w + w end)
            end
            -- The type's own values, the other type's, a table, newproxies.
            for _, w in { {}, newproxy(false), newproxy(true), boxed, taken } do
                local old = getrawmetatable(w)
                setrawmetatable(w, mt)
                exercise(w)
                setrawmetatable(w, old)
                exercise(w)
            end
            -- Through the global metatables of the other types.
            for i, w in { 0, "s", true, print, coroutine.create(print), vector.create(1, 2, 3), buffer.create(1), light } do
                local old = getrawmetatable(w)
                setrawmetatable(w, mt)
                exercise(w)
                setrawmetatable(w, old)
            end
            setrawmetatable(nil, mt)
            exercise(nil)
            setrawmetatable(nil, nil)

            local messages = {}
            local t = {}
            setrawmetatable(t, mt)
            table.insert(messages, select(2, pcall(function() return t.first end)))
            table.insert(messages, select(2, pcall(mt.__index, newproxy(false), "first")))
            table.insert(messages, select(2, pcall(mt.__index, boxed, "first")))
            table.insert(messages, select(2, pcall(mt.__index, 5, "name")))
            table.insert(messages, select(2, pcall(wide.sum, {})))
            table.insert(messages, select(2, pcall(mt.__tostring, "s")))
            -- The type's own values still work (a stale namecall above may
            -- have grown the name).
            assert(wide.first == 1 and wide:sum() == 16 and tostring(wide):sub(1, 4) == "wide" and boxed:get() == 41)
            return uses, errors, messages
            "#,
        )
        .eval()?;
    assert!(uses > 1000, "{uses}");
    assert!(errors > uses / 2, "{errors} of {uses}");
    let expected = [
        "invalid argument #1 to 'first' (Wide expected, got table)",
        "invalid argument #1 to 'first' (Wide expected, got userdata)",
        "invalid argument #1 to 'first' (Wide expected, got BoxedValue)",
        "invalid argument #1 to 'name' (Wide expected, got number)",
        "invalid argument #1 to 'sum' (Wide expected, got table)",
        "invalid argument #1 to '__tostring' (Wide expected, got string)",
    ];
    for (message, expected) in messages.iter().zip(expected) {
        assert!(message.ends_with(expected), "{message:?} does not end with {expected:?}");
    }
    // A userdata taken out of the VM stays dead, whatever metatable it gets.
    assert!(matches!(taken.borrow::<Wide>(), Ok(_)));
    let _ = taken.take::<Wide>()?;
    let after: (bool, bool) = lua
        .load("setrawmetatable(taken, getrawmetatable(wide)) return pcall(function() return taken.first end), pcall(function() return taken:sum() end)")
        .eval()?;
    assert_eq!(after, (false, false));
    Ok(())
}

#[test]
fn callback_errors_are_protected_and_reported_to_rust() -> Result<()> {
    let lua = Lua::new();
    let callback = lua.create_function(|_, ()| -> Result<()> {
        Err(Error::RuntimeError("callback sentinel".to_owned()))
    })?;
    lua.globals().set("fail_native", callback)?;
    let err = lua.load("fail_native()").exec().unwrap_err();
    assert!(err.to_string().contains("callback sentinel"), "{err}");
    // A protected callback error must leave the state usable.
    assert_eq!(lua.load("return 6 * 7").eval::<i64>()?, 42);
    Ok(())
}

#[test]
fn memory_limit_and_instruction_deadline_are_enforced() -> Result<()> {
    let lua = Lua::new();
    lua.set_memory_limit(2 * 1024 * 1024)?;
    let memory_err = lua
        .load("local t = {}; for i = 1, 200000 do t[i] = string.rep('x', 64) end")
        .exec()
        .unwrap_err();
    assert!(
        memory_err.to_string().to_lowercase().contains("memory"),
        "{memory_err}"
    );

    let deadline = Lua::new();
    let deadline_started = std::time::Instant::now();
    deadline.set_interrupt(move |_| {
        if deadline_started.elapsed() > Duration::from_millis(10) {
            Err(Error::RuntimeError("execution deadline".to_owned()))
        } else {
            Ok(VmState::Continue)
        }
    });
    let err = deadline.load("while true do end").exec().unwrap_err();
    assert!(err.to_string().contains("execution deadline"), "{err}");
    Ok(())
}

#[test]
fn bytecode_v9_fixtures_load_and_execute() -> Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let bytes = std::fs::read(root.join("tests/fixtures/luau-v9/tiny.luac"))
        .expect("tiny fixture bytecode");
    let lua = Lua::new();
    let got: i64 = lua.load(&bytes).eval()?;
    assert_eq!(got, 19);

    let bytes = std::fs::read(root.join("tests/fixtures/luau-v9/calculation.luac"))
        .expect("calculation fixture bytecode");
    let lua = Lua::new();
    let got: (i64, String) = lua.load(&bytes).call((2_i64, 3_i64))?;
    assert_eq!(got, (0x1234 ^ 6, "owned-v9".to_owned()));
    Ok(())
}

unsafe extern "C" {
    fn rove_vm_closures_install(state: *mut rove_runtime_sys::ffi::lua_State);
    fn rove_vm_closures_mark(state: *mut rove_runtime_sys::ffi::lua_State, index: std::ffi::c_int);
}

#[test]
fn hookfunction_lua_target_preserves_proto_identity_arity_varargs_yields_and_gc() -> Result<()> {
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            rove_vm_closures_install(state);
        })?;
    }
    let make_exec_hook: rove_runtime_sys::mlua::Function = lua
        .load(
            r#"
            return function(tag)
                local function repl_equal(a, b, ...)
                    return tag .. ":eq:" .. tostring(a), b, ...
                end
                local u1, u2 = 10, 20
                local function repl_more(a, b, ...)
                    return tag .. ":gt:" .. tostring(a + u1 + u2), b, ...
                end
                local repl_yield = function(a, ...)
                    local resumed = coroutine.yield(tag .. ":yield:" .. tostring(a))
                    return "resumed:" .. tostring(resumed), ...
                end
                return repl_equal, repl_more, repl_yield
            end
        "#,
        )
        .set_name("@exec_chunk")
        .eval()?;
    unsafe {
        lua.exec_raw::<()>((make_exec_hook.clone(),), |state| {
            rove_vm_closures_mark(state, -1);
        })?;
    }
    lua.globals().set("make_exec_hook", make_exec_hook)?;

    let ok: bool = lua
        .load(
            r##"
            local repl_eq, repl_gt, repl_yield = make_exec_hook("H")
            assert(isexecutorclosure(repl_eq) and isexecutorclosure(repl_gt) and isexecutorclosure(repl_yield))

            local up = 7
            local function game_fixed(x, y)
                return x + y + up
            end
            local function game_vararg(first, second, ...)
                return first, second, select("#", ...), ...
            end

            local orig_fixed_src, orig_fixed_line, orig_fixed_name, orig_fixed_n, orig_fixed_v =
                debug.info(game_fixed, "slna")
            local orig_va_src, orig_va_line, orig_va_name, orig_va_n, orig_va_v =
                debug.info(game_vararg, "slna")

            assert(not isexecutorclosure(game_fixed))
            assert(not isexecutorclosure(game_vararg))
            assert(orig_fixed_n == 2 and orig_fixed_v == false)
            assert(orig_va_n == 2 and orig_va_v == true)

            -- 1) <= nupvalues (game_fixed has 1 upvalue, repl_eq has 1 upvalue)
            local old_fixed_1 = hookfunction(game_fixed, repl_eq)
            assert(not isexecutorclosure(game_fixed), "target flipped to executor closure")
            assert(isexecutorclosure(repl_eq), "replacement lost executor tag")
            local s, l, n, np, iv = debug.info(game_fixed, "slna")
            assert(s == orig_fixed_src and l == orig_fixed_line and n == orig_fixed_name)
            assert(np == orig_fixed_n and iv == orig_fixed_v)
            local r1, r2 = game_fixed(1, 2, 99)
            assert(r1 == "H:eq:1" and r2 == 2)
            assert(old_fixed_1(3, 4) == 14)
            local cloned_hooked_fixed = clonefunction(game_fixed)
            collectgarbage("collect")
            local cr1, cr2 = cloned_hooked_fixed(5, 6)
            assert(cr1 == "H:eq:5" and cr2 == 6 and not isexecutorclosure(cloned_hooked_fixed))

            -- 2) > nupvalues + vararg forwarding + GC steps
            local old_va_1 = hookfunction(game_vararg, repl_gt)
            assert(not isexecutorclosure(game_vararg))
            assert(isexecutorclosure(repl_gt))
            local vs, vl, vn, vnp, viv = debug.info(game_vararg, "slna")
            assert(vs == orig_va_src and vl == orig_va_line and vn == orig_va_name)
            assert(vnp == orig_va_n and viv == orig_va_v)
            collectgarbage("step", 50)
            local a, b, c, d = game_vararg(5, "two", nil, "tail")
            assert(a == "H:gt:35" and b == "two" and c == nil and d == "tail")
            local o1, o2, o3, o4 = old_va_1(1, 2, "x")
            assert(o1 == 1 and o2 == 2 and o3 == 1 and o4 == "x")

            -- 3) Chained hook + newcclosure + yielding through forwarding proto + GC collect
            local c_hook = newcclosure(function(a, b, ...)
                return "C:" .. tostring(a), b, ...
            end)
            local old_va_2 = hookfunction(game_vararg, c_hook)
            assert(not isexecutorclosure(game_vararg))
            local vs2, vl2, vn2, vnp2, viv2 = debug.info(game_vararg, "slna")
            assert(vs2 == orig_va_src and vl2 == orig_va_line and vn2 == orig_va_name and vnp2 == 2 and viv2 == true)
            local ca, cb, cc = game_vararg(11, 22, 33)
            assert(ca == "C:11" and cb == 22 and cc == 33)
            local p1, p2 = old_va_2(4, 5)
            assert(p1 == "H:gt:34" and p2 == 5)

            hookfunction(game_vararg, repl_yield)
            local co = coroutine.create(function()
                return game_vararg("alpha", "beta", "gamma")
            end)
            local y_ok, y_val = coroutine.resume(co)
            assert(y_ok and y_val == "H:yield:alpha")
            collectgarbage("collect")
            local r_ok, r_a, r_b, r_c = coroutine.resume(co, "omega")
            assert(r_ok and r_a == "resumed:omega" and r_b == "beta" and r_c == "gamma")

            restorefunction(game_fixed)
            restorefunction(game_vararg)
            collectgarbage("collect")
            assert(not isexecutorclosure(game_fixed) and game_fixed(2, 3) == 12)
            assert(not isexecutorclosure(game_vararg))
            local fa, fb, fn, fv = game_vararg(8, 9, "ok")
            assert(fa == 8 and fb == 9 and fn == 1 and fv == "ok")

            -- 4) Synchronous self-restore inside hook + full GC (ci->p UAF test)
            local function self_restore_target(a, b)
                return a + b
            end
            hookfunction(self_restore_target, function(a, b)
                restorefunction(self_restore_target)
                collectgarbage("collect")
                return a * 10 + b
            end)
            assert(self_restore_target(3, 4) == 34)
            assert(self_restore_target(3, 4) == 7)

            -- 5) Suspended coroutine yielded inside hooked target across restore + re-hook + GC
            local function susp_target(x, y)
                return x + y
            end
            local ts, tl, tn, tnp, tiv = debug.info(susp_target, "slna")
            local active_line = nil
            hookfunction(susp_target, function(x, y)
                active_line = debug.info(2, "l")
                local resumed = coroutine.yield(x .. ":" .. y)
                return resumed
            end)
            local co_susp = coroutine.create(function()
                return susp_target("a", "b")
            end)
            local ok_s1, y_s1 = coroutine.resume(co_susp)
            assert(ok_s1 and y_s1 == "a:b" and active_line == tl)
            -- Drop intermediate forwarding proto via re-hook & restore while co_susp is suspended, then GC.
            hookfunction(susp_target, function() return "rehooked" end)
            restorefunction(susp_target)
            collectgarbage("collect")
            local cs, cl, cn, cnp, civ = debug.info(co_susp, 2, "slna")
            assert(cs == ts and cl == tl and cn == tn and cnp == tnp and civ == tiv)
            local ok_s2, y_s2 = coroutine.resume(co_susp, "survived")
            assert(ok_s2 and y_s2 == "survived")

            -- 6) Hooked active/yielded closure with mutable upvalues (uprefs not nilled)
            local mut_uv = 10
            local function active_uv_target()
                local d = coroutine.yield(mut_uv)
                mut_uv = mut_uv + d
                return mut_uv
            end
            local co_uv = coroutine.create(active_uv_target)
            local uv_ok1, uv_v1 = coroutine.resume(co_uv)
            assert(uv_ok1 and uv_v1 == 10)
            hookfunction(active_uv_target, function() return -99 end)
            collectgarbage("collect")
            local uv_ok2, uv_v2 = coroutine.resume(co_uv, 5)
            assert(uv_ok2 and uv_v2 == 15 and mut_uv == 15)
            assert(active_uv_target() == -99)

            -- 7) Caller passing < numparams args preserves exact arg count (no nil-padding)
            local function two_param(a, b)
                return tostring(a) .. ":" .. tostring(b)
            end
            hookfunction(two_param, function(...)
                return select("#", ...), ...
            end)
            assert(two_param() == 0)
            local cnt1, arg1 = two_param("only1")
            assert(cnt1 == 1 and arg1 == "only1")
            hookfunction(two_param, coroutine.yield)
            local co_np = coroutine.create(function()
                return two_param("pause")
            end)
            local np_ok, np_vals = coroutine.resume(co_np)
            assert(np_ok and np_vals == "pause")
            coroutine.resume(co_np, "done")
            return true
        "##,
        )
        .set_name("@game_chunk")
        .eval()?;
    assert!(ok);

    // 8) 150-param (>126) Lua target forwarding + arity preservation
    let params = (1..=150)
        .map(|i| format!("p{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let src150 = format!(
        r##"
        local function wide({params})
            return p1, p150
        end
        local s0, l0, n0, np0, va0 = debug.info(wide, "slna")
        assert(np0 == 150 and va0 == false)
        hookfunction(wide, function(...)
            return select("#", ...), select(1, ...), select(150, ...)
        end)
        local s1, l1, n1, np1, va1 = debug.info(wide, "slna")
        assert(s1 == s0 and l1 == l0 and n1 == n0 and np1 == 150 and va1 == false)
        local c, a1, a150 = wide({args})
        assert(c == 150 and a1 == 1 and a150 == 150)
        restorefunction(wide)
        local r1, r150 = wide({args})
        return r1 == 1 and r150 == 150
    "##,
        args = (1..=150).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
    );
    assert!(lua.load(&src150).eval::<bool>()?);

    // 9) Direct ffi::lua_getargument coverage on PEF_HOOK_FORWARD frames
    //    (fixed under-supplied, exact, over-supplied, vararg, and chained).
    let inspect_args = lua.create_function(|lua, (level, max_n): (i32, i32)| {
        let mut out = Vec::new();
        unsafe {
            lua.exec_raw::<()>((), |state| {
                // Deliberately keep all pushed values on the stack until after
                // the loop finishes to verify consecutive calls don't depend on L->top.
                let mut pushed = 0i32;
                for n in 1..=max_n {
                    let ok = rove_runtime_sys::ffi::lua_getargument(state, level + 1, n);
                    if ok == 0 {
                        out.push(None);
                    } else {
                        pushed += 1;
                        let s = if rove_runtime_sys::ffi::lua_isnil(state, -1) != 0 {
                            Some("<nil>".to_owned())
                        } else {
                            let mut len = 0usize;
                            let ptr = rove_runtime_sys::ffi::lua_tolstring(state, -1, &mut len);
                            let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), len);
                            Some(String::from_utf8_lossy(slice).into_owned())
                        };
                        out.push(s);
                    }
                }
                if pushed > 0 {
                    rove_runtime_sys::ffi::lua_pop(state, pushed);
                }
            })?;
        }
        Ok(out
            .into_iter()
            .map(|v| v.unwrap_or_else(|| "<none>".to_owned()))
            .collect::<Vec<_>>()
            .join(","))
    })?;
    lua.globals().set("inspect_c_args", inspect_args)?;

    let getarg_ok: bool = lua
        .load(
            r#"
            local function fixed3(a, b, c)
                return a, b, c
            end
            local captured = nil
            hookfunction(fixed3, function(...)
                -- Stack: 0=inspect_c_args, 1=this hook closure, 2=fixed3 (PEF_HOOK_FORWARD)
                captured = inspect_c_args(2, 5)
                return ...
            end)
            fixed3("x")
            assert(captured == "x,<nil>,<nil>,<none>,<none>", "under-supplied: " .. tostring(captured))
            fixed3("a", "b", "c")
            assert(captured == "a,b,c,<none>,<none>", "exact: " .. tostring(captured))
            fixed3("a", "b", "c", "extra")
            assert(captured == "a,b,c,<none>,<none>", "over-supplied fixed: " .. tostring(captured))

            -- Chained re-hook on fixed3 preserves hook_numparams=3
            hookfunction(fixed3, function(...)
                captured = inspect_c_args(2, 4)
                return ...
            end)
            fixed3("p")
            assert(captured == "p,<nil>,<nil>,<none>", "chained fixed: " .. tostring(captured))

            -- Hooked vararg target (1 fixed param + ...)
            local function va1(a, ...)
                return a, ...
            end
            hookfunction(va1, function(...)
                captured = inspect_c_args(2, 4)
                return ...
            end)
            va1("head")
            assert(captured == "head,<none>,<none>,<none>", "va1 exact: " .. tostring(captured))
            va1("head", "v1", "v2")
            assert(captured == "head,v1,v2,<none>", "va1 varargs: " .. tostring(captured))
            return true
        "#,
        )
        .eval()?;
    assert!(getarg_ok);
    Ok(())
}

#[test]
fn newcclosure_omits_default_debug_name_and_validates_name_arg() -> Result<()> {
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            rove_vm_closures_install(state);
        })?;
    }
    let debug_name_is_null = lua.create_function(|lua, func: rove_runtime_sys::mlua::Function| unsafe {
        lua.exec_raw::<bool>((func,), |state| {
            let mut ar: rove_runtime_sys::ffi::lua_Debug = std::mem::zeroed();
            let ok = rove_runtime_sys::ffi::lua_getinfo(state, -1, c"n".as_ptr(), &mut ar);
            rove_runtime_sys::ffi::lua_pop(state, 1);
            rove_runtime_sys::ffi::lua_pushboolean(state, if ok != 0 && ar.name.is_null() { 1 } else { 0 });
        })
    })?;
    lua.globals().set("debug_name_is_null", debug_name_is_null)?;
    let ok: bool = lua
        .load(
            r#"
            -- The wrapped Lua function's own frame is hidden from the level walk
            -- (as under a native executor), so level 1 is the C wrapper.
            local unnamed = newcclosure(function(x)
                return debug.info(1, "n"), x + 1
            end)
            assert(debug_name_is_null(unnamed) and debug.info(unnamed, "n") == "")
            local active_n, val = unnamed(41)
            assert(active_n == "" and val == 42)

            local with_nil = newcclosure(function() return 1 end, nil)
            assert(debug_name_is_null(with_nil) and debug.info(with_nil, "n") == "")

            local with_empty = newcclosure(function()
                return debug.info(1, "n")
            end, "")
            assert(debug_name_is_null(with_empty) and debug.info(with_empty, "n") == "")
            assert(with_empty() == "")

            local with_nul = newcclosure(function()
                return debug.info(1, "n")
            end, "\0")
            assert(debug_name_is_null(with_nul) and debug.info(with_nul, "n") == "")
            assert(with_nul() == "")

            local with_embedded_nul = newcclosure(function() return 1 end, "foo\0bar")
            assert(not debug_name_is_null(with_embedded_nul) and debug.info(with_embedded_nul, "n") == "foo")

            local named = newcclosure(function()
                return debug.info(1, "n")
            end, "custom_probe")
            assert(not debug_name_is_null(named) and debug.info(named, "n") == "custom_probe")
            assert(named() == "custom_probe")

            local wrapped_named_c = newcclosure(tostring, "custom_tostring")
            assert(wrapped_named_c ~= tostring and iscclosure(wrapped_named_c) and isnewcclosure(wrapped_named_c) and isexecutorclosure(wrapped_named_c))
            assert(debug.info(wrapped_named_c, "n") == "custom_tostring")
            assert(wrapped_named_c(123) == "123")

            local sandbox = setmetatable({}, { __index = _G })
            local co_c = coroutine.create(function()
                setfenv(0, sandbox)
                local w_sb = newcclosure(tostring, "sb_tostring")
                assert(getfenv(w_sb) == sandbox and getfenv(w_sb) == getfenv(tostring))
                return true
            end)
            local co_c_ok, co_c_res = coroutine.resume(co_c)
            assert(co_c_ok and co_c_res)

            local cloned_unnamed = clonefunction(unnamed)
            local cloned_named = clonefunction(named)
            assert(debug_name_is_null(cloned_unnamed) and debug.info(cloned_unnamed, "n") == "")
            assert(debug.info(cloned_named, "n") == "custom_probe")

            hookfunction(unnamed, function(x) return x * 2 end)
            assert(debug_name_is_null(unnamed) and debug.info(unnamed, "n") == "" and unnamed(5) == 10)
            restorefunction(unnamed)
            local r_n, r_v = unnamed(5)
            assert(debug_name_is_null(unnamed) and debug.info(unnamed, "n") == "" and r_n == "" and r_v == 6)

            assert(newcclosure(print) == print and not isnewcclosure(print))
            assert(newcclosure(print, nil) == print and newcclosure(print, "") == print and newcclosure(print, "\0") == print)
            assert(not pcall(newcclosure, function() end, 123))
            assert(not pcall(newcclosure, function() end, {}))
            assert(not pcall(newcclosure, function() end, true))
            assert(not pcall(newcclosure, print, 123))
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn newlclosure_wraps_c_and_lua_functions_and_preserves_proto_upvalue_yields_and_gc() -> Result<()> {
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            rove_vm_closures_install(state);
        })?;
    }
    let proto_id_of = lua.create_function(|lua, func: rove_runtime_sys::mlua::Function| unsafe {
        lua.exec_raw::<i32>((func,), |state| {
            let mut ar: rove_runtime_sys::ffi::lua_Debug = std::mem::zeroed();
            let ok = rove_runtime_sys::ffi::lua_getinfo(state, -1, c"p".as_ptr(), &mut ar);
            rove_runtime_sys::ffi::lua_pop(state, 1);
            rove_runtime_sys::ffi::lua_pushinteger(
                state,
                if ok != 0 { ar.protoid as rove_runtime_sys::ffi::lua_Integer } else { 0 },
            );
        })
    })?;
    lua.globals().set("proto_id_of", proto_id_of)?;
    let ok: bool = lua
        .load(
            r##"
            -- 1) Rejects non-function arg #1 and non-string arg #2 cleanly.
            assert(not pcall(newlclosure))
            assert(not pcall(newlclosure, nil))
            assert(not pcall(newlclosure, 123))
            assert(not pcall(newlclosure, "str"))
            assert(not pcall(newlclosure, {}))
            assert(not pcall(newlclosure, function() end, 123))
            assert(not pcall(newlclosure, function() end, {}))
            assert(not pcall(newlclosure, print, false))

            -- newlclosure itself is marked and named.
            assert(iscclosure(newlclosure) and isexecutorclosure(newlclosure))
            assert(debug.info(newlclosure, "n") == "newlclosure")

            -- 2) Always creates a new executor-marked Lua closure for both C and Lua targets.
            local wrapped_c = newlclosure(tostring)
            assert(wrapped_c ~= tostring)
            assert(islclosure(wrapped_c) and not iscclosure(wrapped_c))
            assert(not isnewcclosure(wrapped_c) and isexecutorclosure(wrapped_c))
            assert(wrapped_c(99) == "99")

            local wrapped_from_nil_name = newlclosure(tostring, nil)
            assert(islclosure(wrapped_from_nil_name) and debug.info(wrapped_from_nil_name, "n") == "")

            local function orig_lua(a, b, ...)
                return select("#", ...), a, b, ...
            end
            assert(not isexecutorclosure(orig_lua))
            local wrapped_lua = newlclosure(orig_lua)
            assert(wrapped_lua ~= orig_lua)
            assert(islclosure(wrapped_lua) and not iscclosure(wrapped_lua))
            assert(not isnewcclosure(wrapped_lua) and isexecutorclosure(wrapped_lua))

            -- Wrapping a newcclosure yields a distinct Lua closure.
            local nc = newcclosure(function(x) return x * 2 end)
            local wrapped_nc = newlclosure(nc)
            assert(wrapped_nc ~= nc and islclosure(wrapped_nc) and not isnewcclosure(wrapped_nc) and isexecutorclosure(wrapped_nc))
            assert(wrapped_nc(21) == 42)

            -- 3) debug.info("slna") both by value and on active frame (default unnamed + custom name).
            -- The stub's chunk is "=[C]", which debug.info reports like a C function: no line.
            local s, l, n, np, va = debug.info(wrapped_lua, "slna")
            assert(s == "[C]" and l == -1 and n == "" and np == 0 and va == true)

            local named_l = newlclosure(function()
                return debug.info(2, "slna")
            end, "custom_l_name")
            local vs, vl, vn, vnp, vva = debug.info(named_l, "slna")
            assert(vs == "[C]" and vl == -1 and vn == "custom_l_name" and vnp == 0 and vva == true)
            local as, al, an, anp, ava = named_l()
            assert(as == "[C]" and al == -1 and an == "custom_l_name" and anp == 0 and ava == true)

            -- 4) Preserves exact arg count (nil holes), multi-returns (trailing nils), and errors.
            local pack_target = newlclosure(function(...)
                local n_args = select("#", ...)
                local a, b, c, d = ...
                return n_args, a, b, c, d, nil
            end)
            local r = table.pack(pack_target("first", nil, "third"))
            assert(r.n == 6 and r[1] == 3 and r[2] == "first" and r[3] == nil and r[4] == "third" and r[5] == nil and r[6] == nil)
            local r0 = table.pack(pack_target())
            assert(r0.n == 6 and r0[1] == 0)

            local failing = newlclosure(function() error("lclosure_boom") end)
            local fok, ferr = pcall(failing)
            assert(not fok and string.find(tostring(ferr), "lclosure_boom", 1, true) ~= nil)

            -- 5) Environment inheritance (target env -> wrapper env).
            local custom_env = setmetatable({ custom_val = 777 }, { __index = _G })
            local env_fn = function() return custom_val end
            setfenv(env_fn, custom_env)
            local wrapped_env = newlclosure(env_fn)
            assert(getfenv(wrapped_env) == custom_env and wrapped_env() == 777)

            -- 6) Yielding: newlclosure(coroutine.yield) and yielding Lua closure.
            local wrapped_yield = newlclosure(coroutine.yield)
            assert(islclosure(wrapped_yield) and isexecutorclosure(wrapped_yield))
            local co_y = coroutine.create(function(x)
                local a, b, c = wrapped_yield("yield1", nil, x)
                return a, b, c
            end)
            local y1_ok, y1_a, y1_b, y1_c = coroutine.resume(co_y, "yield3")
            assert(y1_ok and y1_a == "yield1" and y1_b == nil and y1_c == "yield3")
            local y2_ok, y2_a, y2_b, y2_c = coroutine.resume(co_y, "resA", nil, "resC")
            assert(y2_ok and y2_a == "resA" and y2_b == nil and y2_c == "resC")

            local wrapped_lua_yield = newlclosure(function(v)
                local got = coroutine.yield(v + 10)
                return got + 5, nil
            end)
            local co_ly = coroutine.create(function()
                return wrapped_lua_yield(3)
            end)
            local ly1_ok, ly1_v = coroutine.resume(co_ly)
            assert(ly1_ok and ly1_v == 13)
            local ly2 = table.pack(coroutine.resume(co_ly, 100))
            assert(ly2.n == 3 and ly2[1] == true and ly2[2] == 105 and ly2[3] == nil)

            -- 7) clonefunction, hookfunction, restorefunction, and hook-with-newlclosure.
            local cloned = clonefunction(wrapped_lua)
            assert(cloned ~= wrapped_lua and islclosure(cloned) and isexecutorclosure(cloned))
            assert(getfenv(cloned) == getfenv(wrapped_lua))
            local c_n, c_a, c_b, c_c = cloned(1, 2, "tail")
            assert(c_n == 1 and c_a == 1 and c_b == 2 and c_c == "tail")

            local prev = hookfunction(wrapped_lua, function(a, b, ...)
                return "hooked", a, b, select("#", ...)
            end)
            assert(isexecutorclosure(wrapped_lua))
            local hk, h_a, h_b, h_n = wrapped_lua(10, 20, "x", "y")
            assert(hk == "hooked" and h_a == 10 and h_b == 20 and h_n == 2)
            local pn, pa, pb, pc = prev(10, 20, "z")
            assert(pn == 1 and pa == 10 and pb == 20 and pc == "z")
            restorefunction(wrapped_lua)
            local rn, ra, rb, rc = wrapped_lua(5, 6, "r")
            assert(rn == 1 and ra == 5 and rb == 6 and rc == "r")

            local target_fn = function(x) return x + 1 end
            hookfunction(target_fn, newlclosure(function(x) return x + 100 end))
            assert(target_fn(4) == 104)
            restorefunction(target_fn)
            assert(target_fn(4) == 5)

            -- 8) Aggressive GC stress when only the newlclosure wrapper roots its inner target + dynamic name.
            local weak_inner = setmetatable({}, { __mode = "v" })
            local wrappers = {}
            for i = 1, 25 do
                local captured_tag = "inner_" .. tostring(i)
                local inner = function(v) return captured_tag .. ":" .. tostring(v) end
                weak_inner[i] = inner
                local dyn_name = "dyn_l_" .. tostring(i)
                wrappers[i] = newlclosure(inner, dyn_name)
                collectgarbage("step", 50)
            end
            collectgarbage("collect")
            for i = 1, 25 do
                assert(weak_inner[i] ~= nil, "inner target prematurely collected at " .. tostring(i))
                assert(debug.info(wrappers[i], "n") == "dyn_l_" .. tostring(i))
                assert(wrappers[i]("ok") == "inner_" .. tostring(i) .. ":ok")
            end
            wrappers = nil
            collectgarbage("collect")
            collectgarbage("collect")
            for i = 1, 25 do
                assert(weak_inner[i] == nil, "wrapped target leaked after wrapper dropped at " .. tostring(i))
            end

            -- 9) protoid != 0, empty "" debugname traceback, setfenv(0, sandbox) C-target env isolation,
            --    setfenv(wl, new_env), direct coroutine.create(wl), 0-return, pcall/xpcall, newcclosure(wl), and >255 varargs.
            local p1 = newlclosure(tostring)
            local p2 = newlclosure(tostring)
            assert(proto_id_of(p1) ~= 0 and proto_id_of(p2) ~= 0 and proto_id_of(p1) ~= proto_id_of(p2))

            local empty_l = newlclosure(function() return debug.traceback("", 2) end, "")
            assert(debug.info(empty_l, "n") == "")
            local empty_l_trace = empty_l()
            assert(string.find(empty_l_trace, "function ", 1, true) == nil, "empty newlclosure debugname leaked 'function ' into traceback: " .. tostring(empty_l_trace))

            local nul_l = newlclosure(function() return debug.traceback("", 2) end, "\0")
            assert(debug.info(nul_l, "n") == "")
            local nul_l_trace = nul_l()
            assert(string.find(nul_l_trace, "function ", 1, true) == nil, "leading-NUL newlclosure debugname leaked 'function ' into traceback: " .. tostring(nul_l_trace))

            local emb_l = newlclosure(function() return debug.info(2, "n") end, "foo\0bar")
            assert(debug.info(emb_l, "n") == "foo" and emb_l() == "foo")

            local root_env = getfenv(0)
            local sandbox = setmetatable({ only_in_sandbox = "yes" }, { __index = root_env })
            local co_env = coroutine.create(function()
                setfenv(0, sandbox)
                local wt = newlclosure(tostring)
                assert(getfenv(wt) == sandbox and getfenv(wt) ~= root_env and getfenv(wt) == getfenv(tostring))
                setfenv(wt, root_env)
                assert(getfenv(wt) == root_env)
                return true
            end)
            local env_ok, env_res = coroutine.resume(co_env)
            assert(env_ok and env_res)

            local zero_ret = newlclosure(function() end)
            assert(table.pack(zero_ret()).n == 0)

            local direct_y = newlclosure(function(x)
                local r = coroutine.yield(x + 1)
                return r * 2
            end)
            local co_direct = coroutine.create(direct_y)
            local cd1, cv1 = coroutine.resume(co_direct, 9)
            assert(cd1 and cv1 == 10)
            local cd2, cv2 = coroutine.resume(co_direct, 21)
            assert(cd2 and cv2 == 42)

            local co_pcall = coroutine.create(function()
                local ok_pc, v_pc = pcall(direct_y, 4)
                return ok_pc, v_pc
            end)
            local pc1_ok, pc1_val = coroutine.resume(co_pcall)
            assert(pc1_ok and pc1_val == 5)
            local pc2_ok, pc2_in_ok, pc2_val = coroutine.resume(co_pcall, 15)
            assert(pc2_ok and pc2_in_ok and pc2_val == 30)

            local x_ok, x_msg = xpcall(newlclosure(function() error("xp_boom") end), function(e) return "caught:" .. tostring(e) end)
            assert(not x_ok and string.find(x_msg, "caught:", 1, true) ~= nil)

            local nc_over_wl = newcclosure(newlclosure(function(a, b) return a + b, nil end))
            local nc_pack = table.pack(nc_over_wl(12, 30))
            assert(nc_pack.n == 2 and nc_pack[1] == 42 and nc_pack[2] == nil)

            local wide_in = {}
            for i = 1, 260 do wide_in[i] = i end
            local wide_l = newlclosure(function(...)
                return select("#", ...), select(1, ...), select(260, ...)
            end)
            local wc, w1, w260 = wide_l(table.unpack(wide_in, 1, 260))
            assert(wc == 260 and w1 == 1 and w260 == 260)

            return true
        "##,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn named_c_wraps_and_newlclosure_stubs_keep_the_stack_walk_yields_errors_and_call_limits() -> Result<()> {
    // newcclosure(C function, name) runs through call_wrapped, which marks
    // "the next frame" hidden from the level walk; that frame is the wrapped
    // C function's own and nothing after it. Yields and errors pass through,
    // and deep chains end in an error.
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            rove_vm_closures_install(state);
        })?;
    }
    let ok: bool = lua
        .load(
            r#"
            -- A named wrap of a C function is a new path through call_wrapped, which
            -- marks "the next frame" hidden from the level walk. That frame is the
            -- wrapped C function's own, and nothing after it.
            local sort, info = table.sort, debug.info
            local function comparator_sees_itself()
                local seen
                local function cmp(a, b) seen = info(1, "f"); return a < b end
                sort({ 2, 1 }, cmp)
                return seen == cmp
            end
            local wts = newcclosure(tostring, "wts")
            for i = 1, 20 do
                assert(wts(i) == tostring(i))
                -- A comparator is called through the C API, where a leftover mark would land.
                assert(comparator_sees_itself(), "a later frame was hidden after a named C wrap call")
            end

            -- A callback the wrapped C function calls is visible; the frame between it
            -- and the script is the named wrapper (pcall's own frame is the hidden one).
            local wpc = newcclosure(pcall, "wpc")
            local function callback()
                return info(1, "f"), info(2, "n"), info(3, "f")
            end
            local function caller()
                local ok, self, wrapper_name, above = wpc(callback)
                return ok, self, wrapper_name, above
            end
            local ok, self, wrapper_name, above = caller()
            assert(ok and self == callback and wrapper_name == "wpc" and above == caller)
            assert(comparator_sees_itself())

            -- Yields pass through a named C wrap in both directions, with nils.
            local wy = newcclosure(coroutine.yield, "wy")
            local co = coroutine.create(function()
                local a, b = wy("out", nil, 3)
                return a, b, "done"
            end)
            local r1 = table.pack(coroutine.resume(co))
            assert(r1.n == 4 and r1[1] and r1[2] == "out" and r1[3] == nil and r1[4] == 3)
            local r2 = table.pack(coroutine.resume(co, "in", nil))
            assert(r2.n == 4 and r2[1] and r2[2] == "in" and r2[3] == nil and r2[4] == "done")
            assert(coroutine.status(co) == "dead")

            -- Errors keep their value through named C wraps, tables included.
            local werr = newcclosure(error, "werr")
            local eok, emsg = pcall(werr, "boom", 0)
            assert(not eok and emsg == "boom")
            local marker = {}
            local tok, tval = wpc(werr, marker)
            assert(not tok and tval == marker)

            -- A chain of named C wraps works below the C-call limit, and above it
            -- fails with an error instead of running off the C stack (which limit
            -- ends it, and so the message, is the VM's business). The same chain
            -- yields 500 times without using up C-call depth.
            local chain, ychain = tostring, coroutine.yield
            for i = 1, 150 do
                chain = newcclosure(chain, "c" .. i)
                ychain = newcclosure(ychain, "y" .. i)
            end
            assert(chain(42) == "42")
            local gen = coroutine.wrap(function()
                local n = 0
                while true do n += ychain(n) end
            end)
            assert(gen() == 0)
            local last
            for i = 1, 500 do last = gen(1) end
            assert(last == 500 and chain(7) == "7")
            local deep = tostring
            for i = 1, 1000 do deep = newcclosure(deep, "d") end
            local dok, derr = pcall(deep, 1)
            assert(not dok and derr ~= nil, "a 1000-deep chain of C wraps must fail")
            assert(chain(8) == "8")

            -- hookfunction, restorefunction and clonefunction treat a named C wrap
            -- like any C closure, and the wrap follows a later hook of its target.
            local hooked_wrap = newcclosure(tostring, "hw")
            local previous = hookfunction(hooked_wrap, function(v) return "hooked:" .. tostring(v) end)
            assert(hooked_wrap(1) == "hooked:1" and previous(1) == "1")
            restorefunction(hooked_wrap)
            assert(hooked_wrap(2) == "2" and info(hooked_wrap, "n") == "hw")
            local copy = clonefunction(hooked_wrap)
            assert(copy ~= hooked_wrap and copy(3) == "3" and info(copy, "n") == "hw")
            assert(isnewcclosure(copy) and isexecutorclosure(copy))
            assert(not isexecutorclosure(tostring) and not isnewcclosure(tostring) and info(tostring, "n") == "tostring")

            -- newlclosure stubs: unbounded recursion ends in an error.
            local stub
            local function count(n) if n == 0 then return 0 end return 1 + stub(n - 1) end
            stub = newlclosure(count)
            assert(stub(5000) == 5000)
            local sok, serr = pcall(stub, 10000000)
            assert(not sok and serr ~= nil, "unbounded recursion through a stub must fail")
            assert(stub(100) == 100)
            return true
        "#,
        )
        .eval()?;
    assert!(ok);
    Ok(())
}

#[test]
fn a_wrapped_call_that_fails_before_its_frame_exists_hides_no_later_frame() -> Result<()> {
    // call_wrapped and hook_target mark "the next frame" hidden from the level
    // walk right before they call the wrapped function. When that call raised
    // before its frame existed ("C stack overflow" at the C-call limit), the
    // mark stayed set and landed on whichever frame the next C-API call
    // created: debug.info(1) and getfenv(1) skipped that frame once.
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| {
            rove_vm_closures_install(state);
        })?;
    }
    let checked: i64 = lua
        .load(
            r#"
            local sort, info, gsub, pcall = table.sort, debug.info, string.gsub, pcall
            local resume, create, getfenv, setfenv, fail = coroutine.resume, coroutine.create, getfenv, setfenv, error

            -- Wrapped calls that fail (or return) before the wrapped function's
            -- frame exists. Each gives a function to call and whether it must fail.
            local function recursion()
                local w
                w = newcclosure(function() return w() end)
                return w, true
            end
            local function recursive_hook()
                local target = newcclosure(function() return 1 end)
                hookfunction(target, function() return target() end)
                return target, true
            end
            local function named_chain()
                local chain = tostring
                for i = 1, 1000 do chain = newcclosure(chain, "c") end
                return function() return chain(1) end, true
            end
            local function recursion_in_a_coroutine()
                local w
                w = newcclosure(function() return w() end)
                local co = create(w)
                -- The error stays in the coroutine: the resumer is the one to check.
                return function() if resume(co) then fail("the recursion must end in an error") end end, false
            end
            local function inactive_prototype()
                local function outer() local function inner() return 1 end return inner end
                return newcclosure(debug.getproto(outer, 1)), false
            end
            local failures = {
                ["newcclosure recursion"] = recursion,
                ["a hook that calls what it hooks"] = recursive_hook,
                ["a 1000-deep chain of named C wraps"] = named_chain,
                ["newcclosure recursion in a coroutine"] = recursion_in_a_coroutine,
            }
            if debug.getproto then failures["a wrapped inactive prototype"] = inactive_prototype end

            -- The frame the next C-API call creates, in each of the places one is
            -- made, must still see itself. Everything is set up before the failing
            -- call, so that frame is the very next one.
            local observers = {
                ["a table.sort comparator"] = function(call, fails)
                    local seen
                    local function cmp(a, b) seen = info(1, "f"); return a < b end
                    local list = { 2, 1 }
                    local ok = pcall(call)
                    sort(list, cmp)
                    return ok ~= fails and seen == cmp
                end,
                ["a string.gsub callback"] = function(call, fails)
                    local seen
                    local function replace() seen = info(1, "f"); return "b" end
                    local ok = pcall(call)
                    gsub("a", "a", replace)
                    return ok ~= fails and seen == replace
                end,
                ["a protected call"] = function(call, fails)
                    local body
                    body = function() return info(1, "f") end
                    local ok = pcall(call)
                    local _, seen = pcall(body)
                    return ok ~= fails and seen == body
                end,
                ["a coroutine body"] = function(call, fails)
                    local body
                    body = function() return info(1, "f") end
                    local co = create(body)
                    local ok = pcall(call)
                    local _, seen = resume(co)
                    return ok ~= fails and seen == body
                end,
                ["getfenv(1) in a comparator"] = function(call, fails)
                    local env = setmetatable({}, { __index = getfenv(0) })
                    local seen
                    local function cmp(a, b) seen = getfenv(1); return a < b end
                    setfenv(cmp, env)
                    local list = { 2, 1 }
                    local ok = pcall(call)
                    sort(list, cmp)
                    return ok ~= fails and seen == env
                end,
            }
            local checked = 0
            for failure, make in failures do
                for observer, observe in observers do
                    local call, fails = make()
                    assert(observe(call, fails), observer .. " was hidden after " .. failure)
                    -- ... and nothing is left for the frame after that one either.
                    assert(observe(function() end, false), observer .. " was hidden one call after " .. failure)
                    checked += 1
                end
            end

            -- A call that does run still hides exactly the wrapped function's frame.
            local function levels() return info(1, "f"), info(2, "f") end
            local wrapped = newcclosure(levels)
            local function caller() return wrapped() end
            local first, second = caller()
            assert(first == wrapped and second == caller, "the wrapped frame is hidden behind its C wrapper")
            return checked
        "#,
        )
        .eval()?;
    // Four ways to fail (this VM has no debug.getproto for the fifth), five later frames.
    assert_eq!(checked, 20);
    Ok(())
}

unsafe extern "C-unwind" {
    fn rove_vm_getstack(state: *mut rove_runtime_sys::ffi::lua_State) -> std::ffi::c_int;
    fn rove_vm_setstack(state: *mut rove_runtime_sys::ffi::lua_State) -> std::ffi::c_int;
}

/// A VM with debug.getstack / debug.setstack as the client installs them
/// (rust-client raw_vm_debug.rs).
fn lua_with_stack_functions() -> Result<Lua> {
    let lua = Lua::new();
    let debug: rove_runtime_sys::mlua::Table = lua.globals().get("debug")?;
    let functions: [(&str, rove_runtime_sys::ffi::lua_CFunction); 2] =
        [("getstack", rove_vm_getstack), ("setstack", rove_vm_setstack)];
    for (name, function) in functions {
        let function = unsafe {
            lua.exec_raw::<rove_runtime_sys::mlua::Function>((), |state| {
                rove_runtime_sys::ffi::lua_pushcfunction(state, function);
            })?
        };
        debug.set(name, function)?;
    }
    Ok(lua)
}

#[test]
fn setstack_writes_the_registers_scripts_use_it_for() -> Result<()> {
    let lua = lua_with_stack_functions()?;
    let results: String = lua
        .load(
            r#"
            local results = {}
            local function check(name, source, want)
                local f = assert(loadstring(source))
                local got = table.pack(pcall(f))
                local shown = {}
                for i = 2, got.n do shown[#shown + 1] = tostring(got[i]) end
                local text = table.concat(shown, " ")
                if not got[1] or text ~= want then
                    results[#results + 1] = name .. ": got " .. text .. ", want " .. want
                end
            end
            -- UNC's check.
            check("UNC", [[
                local function test()
                    return "fail", debug.setstack(1, 1, "success")
                end
                return test()
            ]], "success")
            -- Two of the sUNC documentation's examples.
            check("the function about to be called", [[
                return error(debug.setstack(1, 1, function()
                    return function() return "Replaced" end
                end))()
            ]], "Replaced")
            check("the caller's first local", [[
                local OuterValue = 10
                local function InnerFunction()
                    OuterValue += 9
                    debug.setstack(2, 1, 100)
                end
                InnerFunction()
                return OuterValue
            ]], "100")
            -- A script's own registers take a value of any type. (A local the
            -- source never assigns is a constant to the compiler, which may
            -- keep it out of the registers: these are assigned.)
            check("any type over any type", [[
                local value = 0
                value += 1
                local function set(v) debug.setstack(2, 1, v) end
                set("text") local first = value
                set(nil) local second = value
                set(print) local third = value
                return first, second, third == print
            ]], "text nil true")
            check("a temporary register", [[
                local holder = (function(a, b, c, d, e, f, g, h) return a end)(1, 2, 3, 4, 5, 6, 7, 8)
                local marker = {}
                debug.setstack(1, 8, marker)
                local one = debug.getstack(1, 8) == marker
                local all = debug.getstack(1)[8] == marker
                return holder, one, all
            ]], "1 true true")
            -- The arguments of a call being made are registers of the caller too:
            -- here the parameter of the running function `middle`.
            check("a register of the frame being called", [[
                local function inner() debug.setstack(3, 3, "changed") end
                local function middle(x) inner() return x end
                local function outer() local a = tostring(1) return middle("argument") end
                return outer()
            ]], "changed")
            check("out of range", [[
                return (pcall(function() debug.setstack(1, 100000, 1) end)),
                    (pcall(function() debug.setstack(1000, 1, 1) end)),
                    (pcall(debug.setstack, 1, 1, 1))
            ]], "false false false")
            return table.concat(results, "\n")
        "#,
        )
        .eval()?;
    assert_eq!(results, "");
    Ok(())
}

#[test]
fn setstack_leaves_what_running_calls_depend_on_and_raises_an_error() -> Result<()> {
    // From the function a frame is calling upwards, its registers are the stack
    // of that call. The function slot of a running call and the stack of a
    // running C function are read back unchecked (by the VM when the call
    // returns or calls again, by the C function for its arguments), so a
    // different value there crashed the client: setstack refuses it with an
    // error. Each attempt below puts back what it changed straight away, so a
    // VM that accepts one fails the test instead of crashing it.
    let lua = lua_with_stack_functions()?;
    let host_call = lua.create_function(|_, callback: rove_runtime_sys::mlua::Function| {
        // Two calls back into the script: the second goes through the slots
        // the first one tried to change.
        let first: rove_runtime_sys::mlua::Value = callback.call(1)?;
        let second: rove_runtime_sys::mlua::Value = callback.call(2)?;
        Ok((first, second))
    })?;
    lua.globals().set("host_call", host_call)?;
    let report: String = lua
        .load(
            r#"
            local getstack, setstack, info = debug.getstack, debug.setstack, debug.info
            local failures = {}
            local function expect(condition, message)
                if not condition then failures[#failures + 1] = message end
            end
            -- The level of the frame running `f`, seen from the caller.
            local function level_of(f)
                for level = 2, 40 do
                    if info(level + 1, "f") == f then return level end
                end
            end
            -- How many registers the frame at `level` has, seen from the caller.
            local function register_count(level)
                local count = 0
                while pcall(getstack, level + 2, count + 1) do count += 1 end
                return count
            end
            -- The first register of the frame at `level` holding `value`.
            local function register_of(level, value)
                for index = 1, register_count(level + 1) do
                    if rawequal(getstack(level + 1, index), value) then return index end
                end
            end
            -- setstack(level, index, value) through pcall; whatever it changed is
            -- put back before anything can use it. Returns whether it was taken.
            local function attempt(level, index, value)
                local before = getstack(level + 1, index)
                local ok, err = pcall(setstack, level + 2, index, value)
                local now = getstack(level + 1, index)
                if not rawequal(now, before) then setstack(level + 1, index, before) end
                return ok, tostring(err)
            end
            -- Every frame of the stack is still whole: debug.info reads each function.
            local function walk()
                local frames = 0
                for level = 1, 40 do
                    local f = info(level, "f")
                    if f == nil then break end
                    expect(type(f) == "function", "frame " .. level .. " is not a function")
                    frames += 1
                end
                return frames
            end

            -- A Luau frame calling a Luau function: the function slot of that call.
            local function inner()
                local level = level_of(outer_lua)
                local slot = register_of(level, middle_lua)
                expect(slot ~= nil, "no register of outer_lua holds the running middle_lua")
                local ok, err = attempt(level, slot, 12345)
                expect(not ok and err:find("stack index holds a running function", 1, true),
                    "a number over a running Luau function's slot: " .. tostring(ok) .. " " .. err)
                ok, err = attempt(level, slot, function() end)
                expect(not ok, "another function over a running Luau function's slot was taken")
                expect(rawequal(getstack(level, slot), middle_lua), "the running function's slot changed")
                -- Writing back what is there changes nothing and is no error.
                setstack(level, slot, middle_lua)
                expect(walk() >= 4, "the stack walk stopped early")
                return "inner"
            end
            function middle_lua() local result = inner() return result end
            function outer_lua() local kept = "kept" return middle_lua(), kept end
            local lua_result, lua_kept = outer_lua()
            expect(lua_result == "inner" and lua_kept == "kept", "the Luau calls returned " .. tostring(lua_result))

            -- A Luau frame calling a host (Rust) function that calls back into the script.
            local calls = 0
            local function host_outer()
                local kept, changed = tostring("kept"), tostring("before")
                local first, second = host_call(function(n)
                    calls += 1
                    if n ~= 1 then return "second" end
                    local level = level_of(host_outer)
                    local own = register_of(level, "before")
                    setstack(level, own, "after")
                    local slot = register_of(level, host_call)
                    expect(slot ~= nil, "no register of host_outer holds the running host_call")
                    -- The host function's slot and the arguments above it: none
                    -- takes another value, of the same type or not.
                    local ok, err = attempt(level, slot, 12345)
                    expect(not ok and err:find("stack index belongs to a running C function", 1, true),
                        "a number over a running host function's slot: " .. tostring(ok) .. " " .. err)
                    ok = attempt(level, slot, print)
                    expect(not ok, "another C function over a running host function's slot was taken")
                    for index = slot + 1, math.min(slot + 2, register_count(level)) do
                        ok, err = attempt(level, index, 12345)
                        expect(not ok and err:find("running C function", 1, true),
                            "a number over register " .. index .. " of the host call: " .. tostring(ok) .. " " .. err)
                    end
                    -- Writing back what was read is fine, at every level.
                    local written = 0
                    for level = 1, 40 do
                        local source = info(level, "s")
                        if source == nil then break end
                        if source ~= "[C]" then
                            for index = 1, register_count(level) do
                                setstack(level, index, getstack(level, index))
                                written += 1
                            end
                        end
                    end
                    expect(written > 10, "wrote back only " .. written .. " registers")
                    expect(walk() >= 4, "the stack walk stopped early")
                    return "first"
                end)
                return kept, changed, first, second
            end
            local kept, changed, first, second = host_outer()
            expect(kept == "kept" and changed == "after", "host_outer's locals: " .. kept .. " " .. changed)
            expect(first == "first" and second == "second" and calls == 2, "the host call returned " ..
                tostring(first) .. " " .. tostring(second))

            -- A C function of the VM's (table.sort) calling a script's comparator:
            -- its function slot and its arguments (the list, the comparator).
            local function sorter()
                local list = { 3, 1, 2 }
                local checked = false
                local function comparator(a, b)
                    if not checked then
                        checked = true
                        local level = level_of(sorter)
                        local slot = register_of(level, table.sort)
                        expect(slot ~= nil, "no register of sorter holds the running table.sort")
                        for index = slot, slot + 2 do
                            local ok, err = attempt(level, index, 12345)
                            expect(not ok and err:find("running C function", 1, true),
                                "a number over register " .. index .. " of table.sort: " .. tostring(ok) .. " " .. err)
                        end
                    end
                    return a < b
                end
                table.sort(list, comparator)
                return table.concat(list, ",")
            end
            expect(sorter() == "1,2,3", "table.sort did not sort")
            return table.concat(failures, "\n")
        "#,
        )
        .eval()?;
    assert_eq!(report, "");
    // The VM goes on working.
    assert_eq!(lua.load("return 6 * 7").eval::<i64>()?, 42);
    Ok(())
}

#[test]
fn setstack_over_the_table_a_constructor_is_filling_raises_an_error_in_the_constructor() {
    // A value debug.setstack wrote over the register of a table constructor
    // still filling reached SETLIST, which returned from the interpreter in the
    // middle of the frame: resume_continue entered the frame again at its last
    // call and came back to SETLIST forever, a thread spinning with no
    // interrupt to stop it (the client hung past every script timeout). The
    // constructor now raises the error storing into that value raises; another
    // table in its place is filled. The VM runs on a thread of its own so that
    // one that hangs fails the test instead of hanging it.
    const SOURCE: &str = r#"
        local getstack, setstack = debug.getstack, debug.setstack
        local failures = {}
        local function expect(condition, message)
            if not condition then failures[#failures + 1] = message end
        end
        -- Writes `value` over the registers of the calling frame that hold an
        -- empty table with no metatable: the table its constructor is filling.
        local function clobber(value)
            local written = 0
            for index = 1, 255 do
                local read, held = pcall(getstack, 3, index)
                if not read then break end
                if type(held) == "table" and next(held) == nil and getmetatable(held) == nil then
                    setstack(2, index, value)
                    written += 1
                end
            end
            return written
        end
        local shapes = {
            -- SETLIST with a fixed count, after the call.
            first = function(value) local t = { clobber(value), 2, 3 } return t end,
            -- SETLIST taking every result of the last call.
            last = function(value) local t = { 1, 2, clobber(value) } return t end,
        }
        -- The last of these is nil.
        local values = { 12345, "text", true, print, coroutine.create(print), vector.create(1, 2, 3) }
        for name, shape in shapes do
            for i = 1, #values + 1 do
                local value = values[i]
                local ok, err = pcall(shape, value)
                local want = "attempt to index " .. typeof(value) .. " with number"
                expect(not ok and string.find(tostring(err), want, 1, true),
                    name .. " with " .. typeof(value) .. " in place: " .. tostring(ok) .. " " .. tostring(err))
            end
        end
        -- Through a C function's callback and in a coroutine, the error comes
        -- back the way any other error does.
        local sorted, sort_err = pcall(table.sort, { 2, 1 }, function(a, b)
            local t = { clobber(5) }
            return a < b
        end)
        expect(not sorted and string.find(tostring(sort_err), "attempt to index number with number", 1, true),
            "in a table.sort comparator: " .. tostring(sort_err))
        local resumed, co_err = coroutine.resume(coroutine.create(function() return { clobber(5) } end))
        expect(not resumed and string.find(tostring(co_err), "attempt to index number with number", 1, true),
            "in a coroutine: " .. tostring(co_err))
        -- Another table takes the place of the one being filled.
        local function fill(target) local t = { clobber(target), "two" } return t end
        local target = { "kept" }
        local t = fill(target)
        expect(t == target and target[1] == 1 and target[2] == "two",
            "a table in place: " .. tostring(t == target) .. " " .. tostring(target[1]) .. " " .. tostring(target[2]))
        return table.concat(failures, "\n")
    "#;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let report = (|| -> Result<String> {
            let lua = lua_with_stack_functions()?;
            let mut report: String = lua.load(SOURCE).eval()?;
            // A sandboxed environment, as scripts get, takes the in-VM pcall path.
            lua.sandbox(true)?;
            let sandboxed: String = lua.load(SOURCE).eval()?;
            if !sandboxed.is_empty() {
                report = format!("{report}\nsandboxed:\n{sandboxed}");
            }
            // The VM goes on working.
            if lua.load("return 6 * 7").eval::<i64>()? != 42 {
                report.push_str("\nthe VM stopped working");
            }
            Ok(report)
        })()
        .map_err(|error| error.to_string());
        let _ = sender.send(report);
    });
    let report = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the VM hung on a table constructor whose table setstack replaced");
    assert_eq!(report, Ok(String::new()));
}

thread_local! {
    /// The next allocation larger than this many bytes fails, once (0: none).
    static FAIL_NEXT_ALLOCATION_OVER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe extern "C" fn allocator_that_can_fail_once(
    ud: *mut c_void,
    ptr: *mut c_void,
    osize: usize,
    size: usize,
) -> *mut c_void {
    let limit = FAIL_NEXT_ALLOCATION_OVER.with(std::cell::Cell::get);
    if size != 0 && limit != 0 && size > limit {
        FAIL_NEXT_ALLOCATION_OVER.with(|cell| cell.set(0));
        return std::ptr::null_mut();
    }
    unsafe { test_alloc(ud, ptr, osize, size) }
}

/// fail_next_allocation_over(bytes) from a script.
unsafe extern "C-unwind" fn fail_next_allocation_over(
    state: *mut rove_runtime_sys::ffi::lua_State,
) -> std::ffi::c_int {
    let bytes = unsafe { rove_runtime_sys::ffi::lua_tonumber(state, 1) };
    FAIL_NEXT_ALLOCATION_OVER.with(|cell| cell.set(bytes as usize));
    0
}

/// grow_stack(slots) from a script: the thread's stack keeps the room after.
unsafe extern "C-unwind" fn grow_stack(state: *mut rove_runtime_sys::ffi::lua_State) -> std::ffi::c_int {
    unsafe {
        let slots = rove_runtime_sys::ffi::lua_tonumber(state, 1);
        let grown = rove_runtime_sys::ffi::lua_checkstack(state, slots as std::ffi::c_int);
        rove_runtime_sys::ffi::lua_pushboolean(state, grown);
    }
    1
}

#[test]
fn setstack_ends_a_frame_whose_stack_could_not_grow_at_the_end_of_the_stack() {
    // A Luau call sets the new frame's top before it grows the stack for the
    // frame's registers. When growing runs out of memory, that frame stays on
    // the call stack while an xpcall handler runs, its registers reaching past
    // the end of the stack: setstack wrote there, outside the stack (heap
    // corruption that crashed the client). Now its registers end where the
    // stack does, and an index past that is "stack index out of range".
    let names = |prefix: &str, count: usize| {
        (1..=count).map(|i| format!("{prefix}{i}")).collect::<Vec<_>>().join(", ")
    };
    let source = format!(
        r#"
        local getstack, setstack, info = debug.getstack, debug.setstack, debug.info
        local function noop() end
        -- A call of this needs over 200 registers (a function has at most 200 locals).
        local function big(probe)
            local {big} = noop()
            if probe then probe() end
            return a1
        end
        -- How many registers a call of big with one argument has.
        local registers = 0
        big(function() while pcall(getstack, 3, registers + 1) do registers += 1 end end)
        local report = {{}}
        coroutine.wrap(function()
            -- A new thread's stack is small: give it call frames and room for
            -- the handler's calls below, not for big's registers.
            local function deep(n) if n > 0 then return deep(n - 1) + 1 end return 0 end
            deep(12)
            assert(grow_stack(100))
            xpcall(function()
                fail_next_allocation_over(1024) -- growing the stack for big
                big(nil)
            end, function(err)
                report.err = tostring(err)
                for level = 1, 10 do
                    if info(level, "f") == big then report.level = level break end
                end
                -- setstack counts through pcall: one level further.
                local level = (report.level or 0) + 1
                for index = registers + 8, 1, -1 do
                    local ok, e = pcall(setstack, level, index, nil)
                    if ok or not string.find(tostring(e), "stack index out of range", 1, true) then
                        report.highest = index
                        break
                    end
                end
                return err
            end)
        end)()
        return string.format("%s|%d|%d|%d", tostring(report.err), report.level or -1, registers, report.highest or -1)
        "#,
        big = names("a", 199),
    );
    // The VM flags the client runs with (in-VM pcall), which mlua sets when
    // it opens its first VM.
    drop(Lua::new());
    let run = |sandboxed: bool| unsafe {
        use rove_runtime_sys::ffi;
        let state = ffi::lua_newstate(allocator_that_can_fail_once, std::ptr::null_mut());
        assert!(!state.is_null());
        ffi::luaL_openlibs(state);
        ffi::lua_getglobal(state, c"debug".as_ptr());
        ffi::lua_pushcfunction(state, rove_vm_getstack);
        ffi::lua_setfield(state, -2, c"getstack".as_ptr());
        ffi::lua_pushcfunction(state, rove_vm_setstack);
        ffi::lua_setfield(state, -2, c"setstack".as_ptr());
        ffi::lua_pop(state, 1);
        ffi::lua_pushcfunction(state, fail_next_allocation_over);
        ffi::lua_setglobal(state, c"fail_next_allocation_over".as_ptr());
        ffi::lua_pushcfunction(state, grow_stack);
        ffi::lua_setglobal(state, c"grow_stack".as_ptr());
        if sandboxed {
            // A safe environment, as scripts get: xpcall runs inside the VM and
            // its handler runs from the thread's resume.
            ffi::luaL_sandbox(state, 1);
        }
        let bytecode = ffi::luau_compile(source.as_bytes(), Default::default());
        assert_eq!(
            ffi::luau_load(state, c"=oom".as_ptr(), bytecode.as_ptr().cast(), bytecode.len(), 0),
            0
        );
        let status = ffi::lua_pcall(state, 0, 1, 0);
        let result = ffi::lua_tostring(state, -1);
        let text = if result.is_null() {
            "(not a string)".to_owned()
        } else {
            std::ffi::CStr::from_ptr(result).to_string_lossy().into_owned()
        };
        assert_eq!(status, 0, "{text}");
        ffi::lua_close(state);
        text
    };
    for sandboxed in [false, true] {
        let report = run(sandboxed);
        let report = format!("{report}|sandboxed {sandboxed}");
        let fields: Vec<&str> = report.split('|').collect();
        assert_eq!(fields.len(), 5, "{report}");
        let (registers, highest): (i64, i64) = (fields[2].parse().unwrap(), fields[3].parse().unwrap());
        // The call ran out of memory growing the stack, and its frame was found.
        assert!(fields[0].contains("not enough memory"), "{report}");
        assert!(fields[1].parse::<i64>().unwrap() >= 2, "{report}");
        assert!(registers > 200, "{report}");
        // Its highest register setstack takes is inside the stack, below where the
        // frame's top would be.
        assert!(highest >= 1 && highest < registers, "{report}");
    }
}

/// Runs `f` on a new thread with a native stack of `stack` bytes. A native
/// stack overflow aborts the test binary.
fn on_stack<T: Send + 'static>(stack: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(f)
        .expect("test thread")
        .join()
        .expect("test thread result")
}

/// `spawn(f)`: resumes a new thread running `f` at once, as the task
/// scheduler's task.spawn does (mlua's resume goes through
/// rove_resume_scheduled), and returns the resume's error, if any.
fn lua_with_spawn() -> Lua {
    let lua = Lua::new();
    let spawn = lua
        .create_function(|lua, f: rove_runtime_sys::mlua::Function| {
            let thread = lua.create_thread(f)?;
            Ok(thread.resume::<()>(()).err().map(|error| error.to_string()))
        })
        .unwrap();
    lua.globals().set("spawn", spawn).unwrap();
    lua
}

#[test]
fn the_native_stack_guard_ends_host_resume_recursion_before_the_stack_runs_out() {
    // 200 nested host resumes are allowed; on a stack too small for them the
    // innermost one that would leave too little stack fails instead.
    let (depth, failure) = on_stack(256 * 1024, || {
        lua_with_spawn()
            .load(
                r#"
                local depth, failure = 0, nil
                local function f()
                    depth += 1
                    local e = spawn(f)
                    if e and not failure then failure = e end
                end
                f()
                return depth, failure
                "#,
            )
            .eval::<(i64, Option<String>)>()
            .unwrap()
    });
    assert!(depth < 201, "{depth}: the scheduler's own nesting limit ended it");
    assert!(failure.as_deref().is_some_and(|e| e.contains("C stack overflow")), "{failure:?}");
}

#[test]
fn the_native_stack_guard_ends_c_call_recursion_before_the_stack_runs_out() {
    // string.gsub calling back into Lua: one native level per C call, under
    // the C-call limit.
    let (depth, ok, message) = on_stack(160 * 1024, || {
        Lua::new()
            .load(
                r#"
                local depth = 0
                local function g() depth += 1 return (string.gsub("a", "a", g)) end
                local ok, e = pcall(g)
                return depth, ok, tostring(e)
                "#,
            )
            .eval::<(i64, bool, String)>()
            .unwrap()
    });
    assert!(!ok && message.contains("C stack overflow"), "{message}");
    assert!(depth < 190, "{depth}: the C-call limit ended it");
}

#[test]
fn host_resumes_nested_under_deep_coroutine_wraps_end_in_c_stack_overflow() {
    // Each host resume used to start a fresh C-call count, so a resume under
    // 190 nested coroutine.wrap calls whose thread did it again overflowed the
    // native stack (about 35 levels on 2 MB). The levels held below a host
    // resume now carry over and the innermost one fails.
    let (depth, failure) = on_stack(2 * 1024 * 1024, || {
        lua_with_spawn()
            .load(
                r#"
                local depth, failure = 0, nil
                local function nest()
                    depth += 1
                    local f = function()
                        local e = spawn(nest)
                        if e and not failure then failure = e end
                    end
                    for _ = 1, 190 do f = coroutine.wrap(f) end
                    f()
                end
                nest()
                return depth, failure
                "#,
            )
            .eval::<(i64, Option<String>)>()
            .unwrap()
    });
    assert!((2..=10).contains(&depth), "{depth}");
    assert!(failure.as_deref().is_some_and(|e| e.contains("C stack overflow")), "{failure:?}");
}

unsafe extern "C-unwind" {
    fn rove_vm_wrap_vector3_new(state: *mut rove_runtime_sys::ffi::lua_State);
    fn rove_vm_wrap_vector_index(state: *mut rove_runtime_sys::ffi::lua_State);
    fn rove_vm_wrap_instance_index(state: *mut rove_runtime_sys::ffi::lua_State);
    fn rove_vm_fast_fallback(
        state: *mut rove_runtime_sys::ffi::lua_State,
        nargs: std::ffi::c_int,
        nresults: std::ffi::c_int,
    ) -> std::ffi::c_int;
}

/// A native front end that hands every call to the function in its upvalue
/// 1, as the client's datatype front ends do with what they don't answer.
unsafe extern "C-unwind" fn fallback_front_end(state: *mut rove_runtime_sys::ffi::lua_State) -> std::ffi::c_int {
    unsafe { rove_vm_fast_fallback(state, rove_runtime_sys::ffi::lua_gettop(state), 1) }
}

/// Every call a native function makes in its own place, costing the script no
/// C-call level (a datatype front end's fallback, Instance __index calling a
/// getter, the type's own __index or the member helper, the coroutine resume
/// hooks, taking over a task.wait yielded to coroutine.resume), cannot yield,
/// like any call a native function makes: also when the native function
/// itself was called from a point that can (a coroutine's body, pcall in one).
/// It used to be yieldable there, and a yield in it (the deadline
/// preemption, a script function that yields) suspended the thread under a
/// native frame that cannot be continued.
#[test]
fn a_native_functions_call_into_the_host_in_its_place_cannot_yield() -> Result<()> {
    use rove_runtime_sys::ffi;
    use rove_runtime_sys::mlua::{Function, Vector};
    let lua = Lua::new();
    unsafe {
        lua.exec_raw::<()>((), |state| rove_vm_closures_install(state))?;
    }
    // The host function each one calls: a yield there must fail with the
    // boundary error.
    let probe: Function = lua
        .load(
            r#"
            return function()
                if coroutine.isyieldable() then return "yieldable" end
                local ok, message = pcall(coroutine.yield)
                return if ok then "yielded" else message
            end
            "#,
        )
        .eval()?;
    let vector3_new: Function = unsafe { lua.exec_raw((probe.clone(),), |state| rove_vm_wrap_vector3_new(state))? };
    let vector_index: Function =
        unsafe { lua.exec_raw((probe.clone(), lua.create_table()?), |state| rove_vm_wrap_vector_index(state))? };
    let front_end: Function = unsafe {
        lua.exec_raw((probe.clone(), false), |state| {
            ffi::lua_pushcclosurek(state, fallback_front_end, std::ptr::null(), 2, None);
        })?
    };
    // Instance __index's upvalues: the member helper, getters, methods, the
    // type's own __index, and no metatable (any self passes).
    let getters = lua.create_table()?;
    getters.set("Name", probe.clone())?;
    let instance_index: Function = unsafe {
        lua.exec_raw((probe.clone(), getters, lua.create_table()?, probe.clone(), false), |state| {
            rove_vm_wrap_instance_index(state)
        })?
    };
    // ...and one with no getters table, which hands every key to the helper.
    let helper_index: Function = unsafe {
        lua.exec_raw((probe.clone(), false, lua.create_table()?, probe.clone(), false), |state| {
            rove_vm_wrap_instance_index(state)
        })?
    };
    // coroutine.resume's hook, and the function that takes over a task.wait
    // a coroutine yielded to coroutine.resume instead of the scheduler.
    let hook: Function = lua
        .load("local probe = ... return function() hooked = probe() end")
        .call(probe.clone())?;
    let hooks = lua.create_table()?;
    hooks.raw_push(hook)?;
    lua.set_named_registry_value("Rove.CoroutineResumeHooks", hooks)?;
    let marker = lua.create_table()?;
    lua.set_named_registry_value("Rove.TaskWaitMarker", marker.clone())?;
    let adopt: Function = lua
        .load("local probe = ... return function() adopted = probe() end")
        .call(probe)?;
    lua.set_named_registry_value("Rove.AdoptWait", adopt)?;

    let report: String = lua
        .load(
            r#"
            local vector3_new, vector_index, front_end, instance_index, helper_index, marker, v = ...
            local cases = {
                {"Vector3.new fallback", function() return vector3_new("x") end},
                {"vector __index fallback", function() return vector_index(v, "Nope") end},
                {"front end fallback", function() return front_end(1, 2) end},
                {"Instance __index getter", function() return instance_index({}, "Name") end},
                {"Instance __index own __index", function() return instance_index({}, "Other") end},
                {"Instance __index helper", function() return helper_index({}, "Other") end},
                {"coroutine.resume hook", function()
                    hooked = nil
                    coroutine.resume(coroutine.create(function() end))
                    return hooked
                end},
                {"coroutine.wrap hook", function()
                    hooked = nil
                    coroutine.wrap(function() end)()
                    return hooked
                end},
                {"adopting a wait", function()
                    adopted = nil
                    coroutine.resume(coroutine.create(function() coroutine.yield(marker, 0) end))
                    return adopted
                end},
            }
            local out = {}
            for _, case in cases do
                local name, f = case[1], case[2]
                -- Called in a coroutine's body, in a pcall there, and from
                -- this chunk (the main thread cannot yield at all).
                local direct = coroutine.wrap(function() return f() end)()
                local protected = coroutine.wrap(function() return select(2, pcall(f)) end)()
                local main = f()
                table.insert(out, string.format("%s: %s / %s / %s", name, tostring(direct), tostring(protected), tostring(main)))
            end
            return table.concat(out, "\n")
            "#,
        )
        .call((vector3_new, vector_index, front_end, instance_index, helper_index, marker, Vector::new(1.0, 2.0, 3.0)))?;
    let refused = "attempt to yield across metamethod/C-call boundary";
    for line in report.lines() {
        let (name, outcomes) = line.split_once(": ").unwrap();
        for outcome in outcomes.split(" / ") {
            assert!(outcome.ends_with(refused), "{name}: {outcome}\n{report}");
        }
    }
    assert_eq!(report.lines().count(), 9, "{report}");
    Ok(())
}
