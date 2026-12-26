use std::os::raw::{c_char, c_int, c_void};
use std::{mem, ptr};

use crate::error::Result;
use crate::userdata::collect_userdata;
use crate::util::{TypeKey, check_stack, push_table, rawset_field};

// Rove (rust-runtime-sys vm_userdata.cpp): what a userdata is. A script can
// put any metatable on any value (setrawmetatable), so a metatable does not
// say what a userdata holds: every userdata made here keeps a stamp slot after
// its value, set to the metatable it is given here, its type for good.
unsafe extern "C-unwind" {
    /// `lua_setmetatable(state, -2)` for a userdata just made here (with a
    /// stamp slot, see `push_userdata`), which also records the metatable on
    /// top as its type.
    pub(crate) fn rove_userdata_settype(state: *mut ffi::lua_State);
    /// Pushes a new userdata of `size` bytes (the value, then the stamp)
    /// with the destructor `dtor` and the metatable at `metatable` as its
    /// type; returns its data.
    pub(crate) fn rove_userdata_new(
        state: *mut ffi::lua_State,
        size: usize,
        dtor: ffi::lua_Destructor,
        metatable: c_int,
    ) -> *mut c_void;
    /// Whether the value at `index` was made here with the metatable at
    /// `metatable`.
    pub(crate) fn rove_userdata_is(state: *mut ffi::lua_State, index: c_int, metatable: c_int) -> c_int;
    /// The metatable a userdata was made with here, whatever its metatable
    /// is now; null for any other value.
    pub(crate) fn rove_userdata_type_metatable(state: *mut ffi::lua_State, index: c_int) -> *const c_void;
    /// The same, only while that is still the userdata's metatable.
    pub(crate) fn rove_userdata_own_metatable(state: *mut ffi::lua_State, index: c_int) -> *const c_void;
    /// What a value is, for argument errors: its typeof, a userdata named by
    /// the `__type` of the metatable it has now (copy the name before running
    /// anything).
    pub(crate) fn rove_value_typename(state: *mut ffi::lua_State, index: c_int, len: *mut usize) -> *const c_char;
}

/// The stamp slot after a userdata's value (see `rove_userdata_settype`).
pub(crate) const USERDATA_STAMP_SIZE: usize = mem::size_of::<*const c_void>();

// Pushes the userdata and attaches a metatable with __gc method.
// Internally uses 3 stack spaces, does not call checkstack.
pub(crate) unsafe fn push_internal_userdata<T: TypeKey>(
    state: *mut ffi::lua_State,
    t: T,
    protect: bool,
) -> Result<*mut T> {
    let ud_ptr = push_userdata(state, t, protect)?;
    get_internal_metatable::<T>(state);
    rove_userdata_settype(state);
    Ok(ud_ptr)
}

#[track_caller]
pub(crate) unsafe fn get_internal_metatable<T: TypeKey>(state: *mut ffi::lua_State) {
    ffi::lua_rawgetp(state, ffi::LUA_REGISTRYINDEX, T::type_key());
    debug_assert!(ffi::lua_isnil(state, -1) == 0, "internal metatable not found");
}

// Initialize the internal metatable for a type T (with __gc method).
// Uses 6 stack spaces and calls checkstack.
pub(crate) unsafe fn init_internal_metatable<T: TypeKey>(
    state: *mut ffi::lua_State,
    customize_fn: Option<fn(*mut ffi::lua_State)>,
) -> Result<()> {
    check_stack(state, 6)?;

    push_table(state, 0, 3, true)?;

    #[cfg(not(feature = "luau"))]
    {
        ffi::lua_pushcfunction(state, collect_userdata::<T>);
        rawset_field(state, -2, "__gc")?;
    }

    // Rove: getmetatable(instance) answers like Roblox.
    ffi::lua_pushstring(state, cstr!("The metatable is locked"));
    rawset_field(state, -2, "__metatable")?;

    protect_lua!(state, 1, 0, |state| {
        if let Some(f) = customize_fn {
            f(state);
        }

        ffi::lua_rawsetp(state, ffi::LUA_REGISTRYINDEX, T::type_key());
    })?;

    Ok(())
}

// Uses up to 1 stack space, does not call `checkstack`
pub(crate) unsafe fn get_internal_userdata<T: TypeKey>(
    state: *mut ffi::lua_State,
    index: c_int,
    mut type_mt_ptr: *const c_void,
) -> *mut T {
    // Rove: only a userdata made with that metatable that still has it (see
    // `rove_userdata_settype`): scripts reach these values through getgc and
    // can copy their metatables.
    let mt_ptr = rove_userdata_own_metatable(state, index);
    if mt_ptr.is_null() {
        return ptr::null_mut();
    }
    if type_mt_ptr.is_null() {
        get_internal_metatable::<T>(state);
        type_mt_ptr = ffi::lua_topointer(state, -1);
        ffi::lua_pop(state, 1);
    }
    if mt_ptr != type_mt_ptr {
        return ptr::null_mut();
    }
    ffi::lua_touserdata(state, index) as *mut T
}

// Internally uses 3 stack spaces, does not call checkstack.
#[inline]
pub(crate) unsafe fn push_uninit_userdata<T>(state: *mut ffi::lua_State, protect: bool) -> Result<*mut T> {
    protect_lua_mem!(state, if protect, 0, 1, |state| {
        ffi::lua_newuserdata(state, const { mem::size_of::<T>() }) as *mut T
    })
}

// Internally uses 3 stack spaces, does not call checkstack.
// Rove: with an empty stamp slot after the value (see `rove_userdata_settype`).
#[inline]
pub(crate) unsafe fn push_userdata<T>(state: *mut ffi::lua_State, t: T, protect: bool) -> Result<*mut T> {
    // At least a pointer wide, so a binding userdata is never as short as
    // the one other kind with an inline destructor (vm_userdata.h).
    let size = const {
        assert!(mem::size_of::<T>() >= mem::size_of::<*const c_void>());
        mem::size_of::<T>() + USERDATA_STAMP_SIZE
    };

    #[cfg(not(feature = "luau"))]
    let ud_ptr =
        protect_lua_mem!(state, if protect, 0, 1, |state| ffi::lua_newuserdata(state, size))? as *mut T;

    #[cfg(feature = "luau")]
    let ud_ptr = protect_lua_mem!(state, if protect, 0, 1, |state| {
        ffi::lua_newuserdatadtor(state, size, collect_userdata::<T>)
    })? as *mut T;

    ptr::write(ud_ptr, t);
    clear_userdata_stamp::<T>(ud_ptr);
    Ok(ud_ptr)
}

/// Empties the stamp slot of a userdata just allocated for a `T` with
/// `USERDATA_STAMP_SIZE` spare bytes, so that reused memory cannot hold an
/// old stamp (`rove_userdata_settype` fills it with the metatable).
#[inline(always)]
pub(crate) unsafe fn clear_userdata_stamp<T>(ud_ptr: *mut T) {
    ptr::write_unaligned((ud_ptr as *mut u8).add(mem::size_of::<T>()) as *mut *const c_void, ptr::null());
}

#[inline]
#[track_caller]
pub(crate) unsafe fn get_userdata<T>(state: *mut ffi::lua_State, index: c_int) -> *mut T {
    let ud = ffi::lua_touserdata(state, index) as *mut T;
    mlua_debug_assert!(!ud.is_null(), "userdata pointer is null");
    ud
}

/// Unwraps `T` from the Lua userdata and invalidating it by setting the special "destructed"
/// metatable.
///
/// This method does not check that userdata is of type `T` and was not previously invalidated.
///
/// Uses 1 extra stack space, does not call checkstack.
pub(crate) unsafe fn take_userdata<T>(state: *mut ffi::lua_State, idx: c_int) -> T {
    #[rustfmt::skip]
    let idx = if idx < 0 { ffi::lua_absindex(state, idx) } else { idx };

    // Update the metatable of this userdata to a special one with no `__gc` method and with
    // metamethods that trigger an error on access.
    // We do this so that it will not be double dropped or used after being dropped.
    get_destructed_userdata_metatable(state);
    ffi::lua_setmetatable(state, idx);
    let ud = get_userdata::<T>(state, idx);

    // Update userdata tag to disable destructor and mark as destructed
    #[cfg(feature = "luau")]
    ffi::lua_setuserdatatag(state, idx, 1);

    ptr::read(ud)
}

pub(crate) unsafe fn get_destructed_userdata_metatable(state: *mut ffi::lua_State) {
    let key = &DESTRUCTED_USERDATA_METATABLE as *const u8 as *const c_void;
    ffi::lua_rawgetp(state, ffi::LUA_REGISTRYINDEX, key);
}

pub(crate) static DESTRUCTED_USERDATA_METATABLE: u8 = 0;
