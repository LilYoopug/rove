//! The C side of the env logger (rust-runtime-sys `vm_envlog.cpp`): its
//! records, as `#[repr(C)]` mirrors, and its entry points.
use mlua::ffi::lua_State;
use std::ffi::{c_char, c_int, c_void};

pub const REC_GETGLOBAL: u8 = 1;
pub const REC_SETGLOBAL: u8 = 2;
pub const REC_GETIMPORT: u8 = 3;
pub const REC_GETKEY: u8 = 4;
pub const REC_SETKEY: u8 = 5;
pub const REC_CALL: u8 = 6;
pub const REC_FASTCALL: u8 = 7;
pub const REC_ITERATE: u8 = 8;
pub const REC_RESULT: u8 = 9;
pub const REC_BORN: u8 = 10;
pub const REC_END: u8 = 11;
pub const REC_DROPPED: u8 = 12;
/// Calls of fold slot `aux` only counted (no record): `t_us` of them.
pub const REC_COUNT: u8 = 13;

pub const RES_OK: u32 = 0;
pub const RES_ERRORED: u32 = 1;
pub const RES_LOST: u32 = 2;
pub const RES_NEVER: u32 = 3;
/// The record never happened (a fast call's fallback ran instead): drop it.
pub const RES_DROP: u32 = 4;

pub const F_NAMECALL: u8 = 1;
pub const F_THROUGH_HOOK: u8 = 2;
pub const F_CUT: u8 = 4;
/// Table arguments as they were at the call follow the values (`snap_table`).
pub const F_SNAP: u8 = 8;

/// `how` codes of `REC_BORN` (the order of `model::SpawnHow`).
pub const HOW_UNKNOWN: u32 = 255;

/// Mirror of `RoveEnvRec`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Rec {
    pub op: u8,
    pub flags: u8,
    pub opcode: u16,
    pub tid: u32,
    pub token: u32,
    pub aux: u32,
    pub proto: *const c_void,
    pub closure: *const c_void,
    pub pc: u32,
    pub line: i32,
    pub depth: u32,
    pub val0: u32,
    pub nvals: u32,
    pub extra: u32,
    pub t_us: u64,
}

/// A raw `TValue` (16 bytes: value, extra, tt).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawVal {
    pub value: u64,
    pub extra: i32,
    pub tt: i32,
}

impl RawVal {
    /// Past the pin cap the C side keeps only the type (`extra` = 0x7fff0000 | tt).
    pub fn unpinned_tt(&self) -> Option<i32> {
        (self.tt == mlua::ffi::LUA_TLIGHTUSERDATA && (self.extra & 0x7fff_0000) == 0x7fff_0000).then_some(self.extra & 0xffff)
    }
    /// Identity for GC values (the object address).
    pub fn ptr(&self) -> usize {
        self.value as usize
    }
}

#[repr(C)]
pub struct Drain {
    pub recs: *const Rec,
    pub nrecs: usize,
    pub vals: *const RawVal,
    pub nvals: usize,
    pub reads_dropped: u64,
    pub overflow: u64,
    pub unpinned: u64,
    pub mm_dropped: u64,
}

unsafe extern "C-unwind" {
    pub fn rove_envlog_begin(state: *mut lua_State) -> c_int;
    pub fn rove_envlog_end(state: *mut lua_State);
    pub fn rove_envlog_active(state: *mut lua_State) -> c_int;
    pub fn rove_envlog_mark(state: *mut lua_State, idx: c_int, chunk: u32, root: c_int) -> c_int;
    pub fn rove_envlog_fn_marked(state: *mut lua_State, idx: c_int) -> c_int;
    pub fn rove_envlog_caller_marked(state: *mut lua_State) -> c_int;
    pub fn rove_envlog_watch(state: *mut lua_State, idx: c_int);
    pub fn rove_envlog_quiet_mt(state: *mut lua_State, idx: c_int);
    pub fn rove_envlog_fn_params(state: *mut lua_State, idx: c_int, nparams: *mut c_int, vararg: *mut c_int, names: *mut *const std::ffi::c_char, lens: *mut usize, max: c_int) -> c_int;
    pub fn rove_vm_is_executor_closure(state: *mut lua_State, idx: c_int) -> c_int;
    pub fn rove_envlog_quiet_fn(state: *mut lua_State, idx: c_int);
    pub fn rove_envlog_hold(state: *mut lua_State, idx: c_int);
    pub fn rove_envlog_adopt(parent: *mut lua_State, child: *mut lua_State, how: u32, fn_idx: c_int) -> u32;
    pub fn rove_envlog_adopt_fn(parent: *mut lua_State, child: *mut lua_State, how: u32, fn_state: *mut lua_State, fn_idx: c_int) -> u32;
    pub fn rove_envlog_tid(state: *mut lua_State) -> u32;
    pub fn rove_envlog_token(state: *mut lua_State) -> u32;
    pub fn rove_envlog_thread_end(state: *mut lua_State, status: c_int);
    pub fn rove_envlog_drain(state: *mut lua_State, out: *mut Drain);
    pub fn rove_envlog_quiet_counts(
        state: *mut lua_State,
        f: unsafe extern "C" fn(*const c_void, u64, *mut c_void),
        user: *mut c_void,
    );
    pub fn rove_envlog_push_vals(state: *mut lua_State, from: usize, n: usize) -> c_int;
    pub fn rove_envlog_proto_info(
        state: *mut lua_State,
        proto: *const c_void,
        chunk: *mut u32,
        linedefined: *mut c_int,
        name: *mut *const c_char,
        namelen: *mut usize,
    ) -> c_int;
    pub fn rove_envlog_clear(state: *mut lua_State);
    pub fn rove_envlog_track(state: *mut lua_State, p: *const c_void);
    pub fn rove_envlog_take_freed(state: *mut lua_State, f: unsafe extern "C" fn(*const c_void, *mut c_void), user: *mut c_void);
    pub fn rove_envlog_fn_proto(state: *mut lua_State, idx: c_int) -> *const c_void;
    /// The copy of a hook's replacement that runs for the hooked function
    /// at idx (or the metamethod `name` of the object at idx), or null.
    pub fn rove_vm_hook_copy(state: *mut lua_State, idx: c_int, name: *const std::ffi::c_char) -> *const c_void;
    pub fn rove_envlog_totalbytes(state: *mut lua_State) -> usize;
    pub fn rove_envlog_fold_fn(state: *mut lua_State, idx: c_int, cls: c_int);
    pub fn rove_envlog_setmt_fn(state: *mut lua_State, idx: c_int);
    pub fn rove_envlog_fold_config(state: *mut lua_State, after: u32, min_str: u32);
    pub fn rove_envlog_fold_veto(state: *mut lua_State, id: u32);
    pub fn rove_envlog_materialize_all(state: *mut lua_State);
}

/// The thread bits (lstate.h).
pub const ROVE_THREAD_ENVLOG: u8 = 32;
