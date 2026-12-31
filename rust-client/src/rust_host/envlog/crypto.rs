//! The data trace's engine side (envcrypto): configures the VM's tap
//! (rust-runtime-sys `vm_envlog_tap.h`), registers the light functions,
//! drains its rows at each flush and builds the [`CryptoLog`] at the end of
//! the run (`envlog::crypto` names the algorithms).
//!
//! Options (the `envlog` start object): `trace` = `"normal"` (default),
//! `"deep"` (bigger budgets, every quiet builtin traced too) or `"off"` (no
//! data trace at all: no tap, light builtins counted as quiet calls again,
//! no crypto section, the log of before envcrypto), `quiet` = names only
//! counted, `loud` = names always traced.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, CStr, CString};

use mlua::{Function, Lua, Value as LValue};

use super::{Options, Run};
use crate::envlog::crypto::{self as model, CallStatus, CryptoLog, EventString, ProtoConsts, RingRow, TVal, TraceCall, TraceKind, TraceSite};
use crate::envlog::model::{EventKind, Value};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TapCfg {
    light_site: u32,
    light_total: u32,
    fn_site: u32,
    fn_total: u32,
    write_site: u32,
    write_total: u32,
    snap_elems: u32,
    buf_head: u32,
    writes: u8,
    deep: u8,
    pad: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapScalar {
    tt: u8,
    slen: u8,
    pad: u16,
    len: u32,
    d: f64,
    s: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapRing {
    n: u64,
    tid: u32,
    nv: u8,
    na: u8,
    pad0: u8,
    pad1: u8,
    v: [TapScalar; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapSite {
    proto: *const std::ffi::c_void,
    callee: *const std::ffi::c_void,
    n: u64,
    full: u64,
    pc: u32,
    line: i32,
    chunk: u32,
    fline: i32,
    cline: i32,
    kind: u8,
    op: u8,
    flags: u8,
    nk: u8,
    fname: [u8; 40],
    cname: [u8; 40],
    amin: [f64; 3],
    amax: [f64; 3],
    shifts: u32,
    ring_n: u32,
    ring_head: u32,
    kv: [u32; 8],
    kc: [u32; 8],
    eq: u32,
    ring: *const TapRing,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapRow {
    id: u32,
    site: u32,
    parent: u32,
    tid: u32,
    a0: u32,
    na: u32,
    depth: u32,
    kind: u8,
    flags: u8,
    status: u8,
    pad: u8,
    t_us: u64,
    n: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapRes {
    id: u32,
    status: u32,
    r0: u32,
    nr: u32,
    p0: u32,
    np: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapItem {
    val: u32,
    sub0: u32,
    subn: u32,
    asize: u32,
    bytes0: u32,
    nbytes: u32,
    id: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapBufSnap {
    buf: u64,
    writes: u64,
    t_us: u64,
    len: u32,
    nbytes: u32,
    site: u32,
    why: u32,
    bytes0: u32,
    bufno: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TapProto {
    proto: *const std::ffi::c_void,
    chunk: u32,
    linedefined: i32,
    ints0: u32,
    nints: u32,
    strs0: u32,
    nstrs: u32,
    name: [u8; 40],
}

#[repr(C)]
struct TapDrain {
    rows: *const TapRow,
    nrows: usize,
    res: *const TapRes,
    nres: usize,
    items: *const TapItem,
    nitems: usize,
    pool: *const u8,
    npool: usize,
    nvals: usize,
    dropped: u64,
}

#[repr(C)]
struct TapAll {
    sites: *const TapSite,
    nsites: usize,
    snaps: *const TapBufSnap,
    nsnaps: usize,
    snap_pool: *const u8,
    nsnap_pool: usize,
    protos: *const TapProto,
    nprotos: usize,
    ints: *const i64,
    nints: usize,
    strs: *const u32,
    nstrs: usize,
    str_pool: *const u8,
    nstr_pool: usize,
    light_rows: u64,
    fn_rows: u64,
    samples: u64,
    dropped: u64,
    fast_quiet: *const u64,
}

const _: () = assert!(std::mem::size_of::<TapSite>() == 272);
const _: () = assert!(std::mem::size_of::<TapRing>() == 208);
const _: () = assert!(std::mem::size_of::<TapRow>() == 48);
const _: () = assert!(std::mem::size_of::<TapItem>() == 32);
const _: () = assert!(std::mem::size_of::<TapBufSnap>() == 48);
const _: () = assert!(std::mem::size_of::<TapProto>() == 72);
const _: () = assert!(std::mem::size_of::<TapCfg>() == 40);

unsafe extern "C-unwind" {
    fn rove_envlog_tap_config(state: *mut mlua::ffi::lua_State, cfg: *const TapCfg);
    fn rove_envlog_light_fn(state: *mut mlua::ffi::lua_State, idx: c_int, name: *const c_char);
    fn rove_envlog_tap_drain(state: *mut mlua::ffi::lua_State, out: *mut TapDrain);
    fn rove_envlog_tap_push(state: *mut mlua::ffi::lua_State, from: usize, n: usize) -> c_int;
    fn rove_envlog_tap_clear(state: *mut mlua::ffi::lua_State);
    fn rove_envlog_tap_finish(state: *mut mlua::ffi::lua_State);
    fn rove_envlog_tap_all(state: *mut mlua::ffi::lua_State, out: *mut TapAll);
    fn rove_envlog_tap_op_name(op: u32) -> *const c_char;
    fn rove_envlog_tap_quiet_name(op: u32) -> *const c_char;
    fn rove_envlog_tap_quiet(state: *mut mlua::ffi::lua_State, name: *const c_char);
}

const KNONE: u32 = u32::MAX;
/// Bytes of string values the trace keeps for the analysis, per run.
const FULL_BYTES: usize = 32 << 20;

struct State {
    vm: usize,
    deep: bool,
    calls: Vec<TraceCall>,
    at: HashMap<u32, usize>,
    /// Calls touching a secret: they and what they hold are hidden.
    secret: HashSet<u32>,
    kept_bytes: usize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static REPORT: RefCell<Option<(String, CryptoLog)>> = const { RefCell::new(None) };
}

fn vm_of(lua: &Lua) -> usize {
    unsafe { mlua::ffi::lua_callbacks(lua.current_state_ptr()) as usize }
}

/// Library functions traced as light calls (normal mode).
fn light_default(name: &str) -> bool {
    let (lib, f) = name.split_once('.').unwrap_or(("", name));
    match lib {
        "bit32" | "buffer" | "utf8" => true,
        "string" => !matches!(f, "gmatch"),
        "math" => !matches!(f, "noise" | "huge" | "pi"),
        "table" => matches!(f, "concat" | "insert" | "unpack" | "pack" | "move" | "create" | "remove"),
        "" => matches!(f, "tostring" | "tonumber" | "unpack"),
        _ => false,
    }
}

/// Whether the library function `name` is a light call of the data trace.
pub(crate) fn is_light(name: &str, opts: &Options) -> bool {
    if trace_off(opts) {
        return false;
    }
    if opts.quiet.iter().any(|q| q == name) {
        return false;
    }
    if opts.loud.iter().any(|q| q == name) {
        return true;
    }
    light_default(name) || (opts.trace == "deep" && !name.contains("Instance"))
}

/// `trace: "off"`: the run has no data trace (no tap is made).
pub(crate) fn trace_off(opts: &Options) -> bool {
    opts.trace == "off"
}

/// The run starts: the tap is configured before any proto is marked.
pub(crate) fn start(lua: &Lua, opts: &Options) {
    if trace_off(opts) {
        // No tap: the VM takes none of the data-trace paths (all gated on
        // `E->tap`), drain/finish find no state and no report is made.
        STATE.with(|s| *s.borrow_mut() = None);
        return;
    }
    let deep = opts.trace == "deep";
    let cfg = if deep {
        TapCfg { light_site: 256, light_total: 60_000, fn_site: 256, fn_total: 40_000, write_site: 64, write_total: 20_000, snap_elems: 256, buf_head: 1024, writes: 1, deep: 1, pad: [0; 6] }
    } else {
        TapCfg { light_site: 24, light_total: 6_000, fn_site: 32, fn_total: 4_000, write_site: 16, write_total: 3_000, snap_elems: 64, buf_head: 256, writes: 1, deep: 0, pad: [0; 6] }
    };
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_config(state, &cfg));
    }
    for q in &opts.quiet {
        if let Ok(c) = CString::new(q.as_str()) {
            unsafe {
                let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_quiet(state, c.as_ptr()));
            }
        }
    }
    STATE.with(|s| *s.borrow_mut() = Some(State { vm: vm_of(lua), deep, calls: Vec::new(), at: HashMap::new(), secret: HashSet::new(), kept_bytes: 0 }));
}

/// Registers the light closures (name, function).
pub(crate) fn register(lua: &Lua, list: Vec<(String, Function)>) -> mlua::Result<()> {
    for (name, f) in list {
        let Ok(c) = CString::new(name) else { continue };
        unsafe { lua.exec_raw::<()>((f,), |state| rove_envlog_light_fn(state, -1, c.as_ptr()))? };
    }
    Ok(())
}

fn conv(run: &Run, st: &mut State, items: &[TapItem], pool: &[u8], vals: &[LValue], i: usize, secret: &mut bool) -> TVal {
    let Some(it) = items.get(i) else { return TVal::Nil };
    let v = vals.get(it.val as usize).cloned().unwrap_or(LValue::Nil);
    match v {
        LValue::Nil => TVal::Nil,
        LValue::Boolean(b) => TVal::Bool { v: b },
        LValue::Integer(n) => TVal::num(n as f64),
        LValue::Number(n) => TVal::num(n),
        LValue::String(s) => {
            let b = s.as_bytes();
            let hidden = !run.secrets.scan(&b).is_empty() || run.secrets.holds_piece(&b);
            if hidden {
                *secret = true;
                return TVal::Str { hex: String::new(), len: b.len() as u64, sha256: None, id: it.id, redacted: true, full: Vec::new() };
            }
            let mut t = TVal::str_bytes(&b, it.id);
            if let TVal::Str { full, .. } = &mut t {
                if st.kept_bytes + full.len() > FULL_BYTES {
                    full.clear();
                } else {
                    st.kept_bytes += full.len();
                }
            }
            t
        }
        LValue::Table(_) => {
            let mut arr = Vec::new();
            let mut fields = Vec::new();
            let mut zero = false;
            let mut k = 0usize;
            while k < it.subn as usize {
                let j = it.sub0 as usize + k;
                if items.get(j).is_some_and(|x| x.asize == 0xffff_fffe) {
                    // A field: key item, then its value.
                    let key = match vals.get(items[j].val as usize) {
                        Some(LValue::String(s)) => String::from_utf8_lossy(&s.as_bytes()).into_owned(),
                        _ => String::new(),
                    };
                    let v = conv(run, st, items, pool, vals, j + 1, secret);
                    if !key.is_empty() {
                        fields.push((key, v));
                    }
                    k += 2;
                    continue;
                }
                if k == 0 && items.get(j).is_some_and(|x| x.asize == u32::MAX) {
                    zero = true;
                }
                arr.push(conv(run, st, items, pool, vals, j, secret));
                k += 1;
            }
            TVal::Table { id: it.id, arr, zero, asize: it.asize, fields }
        }
        LValue::Buffer(_) => {
            let from = it.bytes0 as usize;
            let bytes = pool.get(from..from + it.nbytes as usize).unwrap_or(&[]);
            if run.secrets.holds_piece(bytes) || !run.secrets.scan(bytes).is_empty() {
                *secret = true;
                return TVal::Hidden;
            }
            TVal::Buf { hex: model::hex(bytes), len: it.asize as u64, id: it.id }
        }
        LValue::Function(f) => {
            let ptr = f.to_pointer() as usize;
            TVal::Func { name: run.names.get(&ptr).map(|n| n.name.clone()), line: -1 }
        }
        other => TVal::Other { ty: other.type_name().to_string() },
    }
}

/// Values [from, from + n) of a row: items walked over table snapshots.
fn values(run: &Run, st: &mut State, items: &[TapItem], pool: &[u8], vals: &[LValue], from: u32, n: u32, secret: &mut bool) -> Vec<TVal> {
    let mut out = Vec::with_capacity(n as usize);
    let mut i = from as usize;
    for _ in 0..n {
        if i >= items.len() {
            break;
        }
        out.push(conv(run, st, items, pool, vals, i, secret));
        i += 1 + items[i].subn as usize;
    }
    out
}

fn status_of(s: u32) -> CallStatus {
    match s {
        1 => CallStatus::Ok,
        2 => CallStatus::Errored,
        3 => CallStatus::Lost,
        4 => CallStatus::Dropped,
        5 => CallStatus::Never,
        _ => CallStatus::Open,
    }
}

/// Each flush: the tap's rows and results become trace calls.
pub(crate) fn drain(lua: &Lua, run: &mut Run) {
    let vm = vm_of(lua);
    let Some(mut st) = STATE.with(|s| s.borrow_mut().take()) else { return };
    if st.vm != vm {
        STATE.with(|s| *s.borrow_mut() = Some(st));
        return;
    }
    let mut d = TapDrain { rows: std::ptr::null(), nrows: 0, res: std::ptr::null(), nres: 0, items: std::ptr::null(), nitems: 0, pool: std::ptr::null(), npool: 0, nvals: 0, dropped: 0 };
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_drain(state, &mut d));
    }
    if d.nrows == 0 && d.nres == 0 {
        STATE.with(|s| *s.borrow_mut() = Some(st));
        return;
    }
    let slice = |p: *const u8, n: usize| -> Vec<u8> { if n == 0 || p.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() } };
    let rows: Vec<TapRow> = if d.nrows == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(d.rows, d.nrows) }.to_vec() };
    let res: Vec<TapRes> = if d.nres == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(d.res, d.nres) }.to_vec() };
    let items: Vec<TapItem> = if d.nitems == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(d.items, d.nitems) }.to_vec() };
    let pool = slice(d.pool, d.npool);
    let mut vals: Vec<LValue> = Vec::with_capacity(d.nvals);
    let mut at = 0usize;
    while at < d.nvals {
        let n = (d.nvals - at).min(200);
        let from = at;
        let got = unsafe { lua.exec_raw::<mlua::MultiValue>((), |state| { rove_envlog_tap_push(state, from, n); }) };
        match got {
            Ok(mv) if mv.len() == n => vals.extend(mv),
            _ => vals.extend((0..n).map(|_| LValue::Nil)),
        }
        at += n;
    }
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_clear(state));
    }
    for r in &rows {
        let mut secret = false;
        let args = values(run, &mut st, &items, &pool, &vals, r.a0, r.na, &mut secret);
        let kind = match r.kind {
            2 => TraceKind::Script,
            3 => TraceKind::Write,
            _ => TraceKind::Light,
        };
        let call = TraceCall {
            id: r.id,
            parent: (r.parent != KNONE).then_some(r.parent),
            kind,
            site: r.site,
            n: r.n,
            tid: r.tid,
            t_us: r.t_us,
            depth: r.depth,
            sample: r.flags & 4 != 0,
            cut: r.flags & 8 != 0,
            args,
            ret: None,
            status: if kind == TraceKind::Write { CallStatus::Ok } else { CallStatus::Open },
            after: Vec::new(),
        };
        if secret || call.parent.is_some_and(|p| st.secret.contains(&p)) {
            st.secret.insert(r.id);
            if let Some(p) = call.parent {
                st.secret.insert(p);
            }
        }
        st.at.insert(r.id, st.calls.len());
        st.calls.push(call);
    }
    for x in &res {
        let mut secret = false;
        let ret = values(run, &mut st, &items, &pool, &vals, x.r0, x.nr, &mut secret);
        let post = if x.np > 0 { values(run, &mut st, &items, &pool, &vals, x.p0, x.np, &mut secret) } else { Vec::new() };
        let Some(&i) = st.at.get(&x.id) else { continue };
        let c = &mut st.calls[i];
        for (k, v) in post.into_iter().enumerate() {
            if matches!(v, TVal::Nil) {
                continue;
            }
            if c.args.get(k).is_some_and(|a| *a != v) {
                c.after.push((k as u32, v));
            }
        }
        c.status = status_of(x.status);
        if c.status == CallStatus::Dropped {
            c.ret = None;
        } else if x.status == 1 {
            c.ret = Some(ret);
        }
        if secret {
            st.secret.insert(x.id);
        }
    }
    STATE.with(|s| *s.borrow_mut() = Some(st));
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn scalar(s: &TapScalar, run: &Run) -> TVal {
    match s.tt {
        0 => TVal::Nil,
        1 => TVal::Bool { v: s.d != 0.0 },
        2 => TVal::num(s.d),
        3 => {
            let head = &s.s[..s.slen as usize];
            if run.secrets.holds_piece(head) || !run.secrets.scan(head).is_empty() {
                return TVal::Hidden;
            }
            TVal::Str { hex: model::hex(head), len: s.len as u64, sha256: None, id: 0, redacted: false, full: if s.slen as u32 == s.len { head.to_vec() } else { Vec::new() } }
        }
        4 => TVal::Buf { hex: model::hex(&s.s[..s.slen as usize]), len: s.len as u64, id: 0 },
        5 => TVal::Table { id: 0, arr: Vec::new(), zero: false, asize: s.len, fields: Vec::new() },
        _ => TVal::Other { ty: "value".into() },
    }
}

fn hide(v: &mut TVal) {
    if !matches!(v, TVal::Nil) {
        *v = TVal::Hidden;
    }
}

#[cfg(feature = "rust-host")]
fn aes_block(key: &[u8], block: &[u8; 16]) -> Option<([u8; 16], [u8; 16])> {
    use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
    let mut e = GenericArray::clone_from_slice(block);
    let mut d = GenericArray::clone_from_slice(block);
    match key.len() {
        16 => {
            let c = aes::Aes128::new_from_slice(key).ok()?;
            c.encrypt_block(&mut e);
            c.decrypt_block(&mut d);
        }
        24 => {
            let c = aes::Aes192::new_from_slice(key).ok()?;
            c.encrypt_block(&mut e);
            c.decrypt_block(&mut d);
        }
        32 => {
            let c = aes::Aes256::new_from_slice(key).ok()?;
            c.encrypt_block(&mut e);
            c.decrypt_block(&mut d);
        }
        _ => return None,
    }
    Some((e.into(), d.into()))
}

/// The run ends (before the VM's envlog state goes): the report.
pub(crate) fn finish(lua: &Lua, run: &mut Run) {
    drain(lua, run);
    let vm = vm_of(lua);
    let Some(mut st) = STATE.with(|s| s.borrow_mut().take()) else { return };
    if st.vm != vm {
        return;
    }
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_finish(state));
    }
    let mut all: TapAll = unsafe { std::mem::zeroed() };
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| rove_envlog_tap_all(state, &mut all));
    }
    let raw_sites: &[TapSite] = if all.nsites == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.sites, all.nsites) } };
    let mut sites: Vec<TraceSite> = Vec::with_capacity(raw_sites.len());
    for (i, s) in raw_sites.iter().enumerate() {
        let kind = match s.kind {
            2 => TraceKind::Script,
            3 => TraceKind::Write,
            _ => TraceKind::Light,
        };
        let callee = s.callee as usize;
        let name = match kind {
            TraceKind::Script => {
                let n = cstr(&s.fname);
                if n.is_empty() { format!("function_L{}", s.fline) } else { n }
            }
            TraceKind::Write => String::new(),
            TraceKind::Light => {
                let from_op = |op: u32| unsafe {
                    let p = rove_envlog_tap_op_name(op);
                    (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
                };
                if callee != 0 && callee < 257 {
                    from_op(callee as u32 - 1).unwrap_or_else(|| "builtin".into())
                } else {
                    run.names.get(&callee).map(|n| n.name.clone()).or_else(|| from_op(s.op as u32)).unwrap_or_else(|| "function".into())
                }
            }
        };
        let cname = cstr(&s.cname);
        let ring: Vec<RingRow> = if s.ring.is_null() || s.ring_n == 0 {
            Vec::new()
        } else {
            let r = unsafe { std::slice::from_raw_parts(s.ring, 16) };
            // Oldest first.
            let n = s.ring_n as usize;
            let start = if n < 16 { 0 } else { s.ring_head as usize };
            (0..n)
                .map(|k| &r[(start + k) % 16])
                .map(|g| {
                    let na = g.na as usize;
                    let mut args: Vec<TVal> = g.v[..na.min(6)].iter().map(|x| scalar(x, run)).collect();
                    let mut ret = (g.nv as usize > na).then(|| scalar(&g.v[na.min(5)], run));
                    if args.iter().any(|a| matches!(a, TVal::Hidden)) {
                        args.iter_mut().for_each(hide);
                        if let Some(r) = ret.as_mut() {
                            hide(r);
                        }
                    }
                    RingRow { n: g.n, args, ret }
                })
                .collect()
        };
        let mut consts: Vec<(u32, u32)> = (0..s.nk as usize).filter(|k| s.kc[*k] > 0).map(|k| (s.kv[k], s.kc[k])).collect();
        consts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        sites.push(TraceSite {
            id: i as u32,
            kind,
            name,
            namecall: s.flags & 1 != 0,
            chunk: s.chunk,
            line: s.line,
            func: if !cname.is_empty() { Some(cname) } else if s.cline == 0 { Some("the main chunk".into()) } else { None },
            func_line: s.cline,
            callee_line: s.fline,
            n: s.n,
            full: s.full,
            ranges: (0..3).filter(|k| s.amin[*k] <= s.amax[*k]).map(|k| (s.amin[k], s.amax[k])).collect(),
            shifts: (0..32u8).filter(|b| s.shifts & (1 << b) != 0).collect(),
            consts,
            eq: s.eq as u64,
            ring,
            proto: s.proto as usize,
        });
    }
    let snaps: &[TapBufSnap] = if all.nsnaps == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.snaps, all.nsnaps) } };
    let snap_pool: &[u8] = if all.nsnap_pool == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.snap_pool, all.nsnap_pool) } };
    let mut buffers = Vec::new();
    for b in snaps {
        let bytes = snap_pool.get(b.bytes0 as usize..(b.bytes0 + b.nbytes) as usize).unwrap_or(&[]);
        let hidden = run.secrets.holds_piece(bytes) || !run.secrets.scan(bytes).is_empty();
        let writer = (b.site != KNONE).then(|| sites.get(b.site as usize)).flatten();
        let why = match b.why {
            1 => format!("after {} writes, when another line started writing (last writer {})", b.writes, writer.map(|s| format!("L{} {}", s.line, s.name)).unwrap_or_else(|| "?".into())),
            2 => "at buffer.tostring".into(),
            3 => "at the end of the run".into(),
            _ => "when it was made".into(),
        };
        buffers.push(model::BufSnap { buf: b.bufno, len: b.len as u64, hex: if hidden { String::new() } else { model::hex(bytes) }, why, writes: b.writes, site: (b.site != KNONE).then_some(b.site), t_us: b.t_us });
    }
    let raw_protos: &[TapProto] = if all.nprotos == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.protos, all.nprotos) } };
    let ints: &[i64] = if all.nints == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.ints, all.nints) } };
    let strs: &[u32] = if all.nstrs == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.strs, all.nstrs * 2) } };
    let str_pool: &[u8] = if all.nstr_pool == 0 { &[] } else { unsafe { std::slice::from_raw_parts(all.str_pool, all.nstr_pool) } };
    let protos: Vec<ProtoConsts> = raw_protos
        .iter()
        .map(|p| {
            let name = cstr(&p.name);
            ProtoConsts {
                proto: p.proto as usize,
                chunk: p.chunk,
                line: p.linedefined,
                name: (!name.is_empty()).then_some(name),
                ints: ints.get(p.ints0 as usize..(p.ints0 + p.nints) as usize).unwrap_or(&[]).to_vec(),
                strs: (0..p.nstrs as usize)
                    .filter_map(|k| {
                        let at = (p.strs0 as usize + k) * 2;
                        let (off, len) = (*strs.get(at)? as usize, *strs.get(at + 1)? as usize);
                        let b = str_pool.get(off..off + len)?;
                        (run.secrets.scan(b).is_empty()).then(|| b.to_vec())
                    })
                    .collect(),
            }
        })
        .collect();
    // Untraced fast calls (type, typeof, assert, ...): counted with the quiet calls.
    let mut counted = Vec::new();
    if !all.fast_quiet.is_null() {
        let fq = unsafe { std::slice::from_raw_parts(all.fast_quiet, 256) };
        for (op, n) in fq.iter().enumerate() {
            if *n == 0 {
                continue;
            }
            let name = unsafe {
                let mut p = rove_envlog_tap_quiet_name(op as u32);
                if p.is_null() {
                    p = rove_envlog_tap_op_name(op as u32);
                }
                if p.is_null() { format!("builtin #{op}") } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
            };
            run.builder.bump_n(&name, *n);
            counted.push((name, *n));
        }
        run.builder.bumps_done();
    }
    // Secrets: a call that touched one hides its values, and so does every
    // call inside it and every call later handed what it returned.
    let mut hidden_ids: HashSet<u64> = HashSet::new();
    let mut calls = std::mem::take(&mut st.calls);
    // A fast call whose builtin declined: its fallback CALL is the call (recorded as itself).
    calls.retain(|c| c.status != CallStatus::Dropped);
    for i in 0..calls.len() {
        let id = calls[i].id;
        let parent_hidden = calls[i].parent.is_some_and(|p| st.secret.contains(&p));
        let fed = calls[i].args.iter().any(|a| a.id() != 0 && hidden_ids.contains(&a.id()));
        if st.secret.contains(&id) || parent_hidden || fed {
            st.secret.insert(id);
            let c = &mut calls[i];
            for v in c.args.iter_mut().chain(c.ret.iter_mut().flatten()).chain(c.after.iter_mut().map(|(_, v)| v)) {
                if v.id() != 0 {
                    hidden_ids.insert(v.id());
                }
                if !matches!(v, TVal::Str { redacted: true, .. }) {
                    hide(v);
                }
            }
        }
    }
    let kept = calls.len() as u64;
    let total: u64 = sites.iter().map(|s| s.n).sum();
    let mut log = CryptoLog {
        trace: if st.deep { "deep".into() } else { "normal".into() },
        calls,
        sites,
        buffers,
        findings: Vec::new(),
        lineage: Vec::new(),
        functions: Vec::new(),
        structure: Vec::new(),
        kept,
        total,
        dropped: all.dropped,
        counted,
        recon: Vec::new(),
        recon_note: None,
    };
    // Strings the logged events carried (the lineage's ends).
    let mut events: Vec<EventString> = Vec::new();
    for e in run.builder.snapshot().events.iter().rev().take(20_000) {
        if let EventKind::Call { callee, args, .. } = &e.kind {
            let label = match callee {
                crate::envlog::model::Callee::Executor { name, .. } | crate::envlog::model::Callee::Builtin { name } => name.clone(),
                crate::envlog::model::Callee::Method { method, .. } => method.clone(),
                _ => continue,
            };
            for a in args {
                if let Value::Str { s, len, cut, bin: false, redacted: None, .. } = a {
                    if *len >= 4 {
                        let b = s.as_bytes();
                        let _ = cut;
                        events.push(EventString { label: label.clone(), seq: e.seq, bytes: b[..b.len().min(32)].to_vec(), len: *len });
                    }
                }
            }
        }
    }
    #[cfg(feature = "rust-host")]
    let block: Option<model::BlockFn> = Some(&aes_block);
    #[cfg(not(feature = "rust-host"))]
    let block: Option<model::BlockFn> = None;
    model::analyze(&mut log, &protos, &events, block);
    // envrecon: the algorithms rebuilt from the VM's dataflow.
    let names: HashMap<usize, String> = run.names.iter().map(|(k, v)| (*k, v.name.clone())).collect();
    let secrets = &run.secrets;
    let secret = |b: &[u8]| !secrets.scan(b).is_empty() || secrets.holds_piece(b);
    let (recon, note) = super::recon::finish(lua, &names, &secret);
    log.recon = recon;
    log.recon_note = note;
    if log.total == 0 && log.buffers.is_empty() && log.findings.is_empty() && log.counted.is_empty() && log.recon.is_empty() {
        // Nothing went through the data trace: no section, no summary field.
        return;
    }
    REPORT.with(|r| *r.borrow_mut() = Some((run.opts.run.clone(), log)));
}

/// The report of the run that just ended (taken once).
pub(crate) fn take_report(run: &str) -> Option<Box<CryptoLog>> {
    REPORT.with(|r| {
        let mut r = r.borrow_mut();
        match r.take() {
            Some((id, log)) if id == run => Some(Box::new(log)),
            other => {
                *r = other;
                None
            }
        }
    })
}

/// The summary's optional `crypto` field.
pub(crate) fn summary(log: &CryptoLog) -> serde_json::Value {
    serde_json::json!({
        "trace": log.trace,
        "algorithms": log.findings.iter().map(|f| f.algorithm.clone()).collect::<Vec<_>>(),
        "findings": log.findings.iter().map(|f| serde_json::json!({"algorithm": f.algorithm, "confidence": f.confidence, "verified": f.verified, "material": f.material})).collect::<Vec<_>>(),
        "kept": log.kept,
        "total": log.total,
        "functions": log.sites.iter().filter(|s| s.kind == TraceKind::Script).count(),
    })
}
