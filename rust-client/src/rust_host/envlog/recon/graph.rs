//! The reconstruction trace (rust-runtime-sys `vm_envlog_recon.h`) replayed
//! into a dataflow graph: every value the script computed is a node made by
//! the op that produced it, linked to the nodes it read (by the register,
//! upvalue or table slot it came through, never by an equal number). A read
//! whose shadow does not hold the value the VM saw becomes a leaf with that
//! value: provenance never claims a value the script did not have.
use std::collections::HashMap;

pub type NodeId = u32;
pub const NONE: u32 = u32::MAX;

// Stream value tags (vm_envlog_recon.h RV_*).
pub const T_NIL: u8 = 0;
pub const T_BOOL: u8 = 1;
pub const T_LIGHT: u8 = 2;
pub const T_NUM: u8 = 3;
pub const T_STR: u8 = 4;
pub const T_TABLE: u8 = 5;
pub const T_FN: u8 = 6;
pub const T_UDATA: u8 = 7;
pub const T_THREAD: u8 = 8;
pub const T_BUF: u8 = 9;
pub const T_LOC: u8 = 0xFE;

/// A value: numbers by their bits, strings by id (`Graph::strs`), objects by
/// a per-trace id (an address the GC freed gets a new id when reused).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Val {
    pub tt: u8,
    pub bits: u64,
}

impl Val {
    pub const NIL: Val = Val { tt: T_NIL, bits: 0 };
    pub fn num(d: f64) -> Val {
        Val { tt: T_NUM, bits: d.to_bits() }
    }
    pub fn as_num(&self) -> Option<f64> {
        (self.tt == T_NUM).then(|| f64::from_bits(self.bits))
    }
    pub fn is_obj(&self) -> bool {
        matches!(self.tt, T_TABLE | T_FN | T_UDATA | T_THREAD | T_BUF)
    }
    pub fn truthy(&self) -> bool {
        !(self.tt == T_NIL || (self.tt == T_BOOL && self.bits == 0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum K {
    /// A value seen with no provenance (written by code the trace does not see).
    Unknown,
    /// A constant of the code (LOADK, LOADN, a K operand, nil/true/false).
    Lit,
    /// Parameter `x` of frame `frame`; arg 0: the caller's value (NONE: none).
    Param,
    /// Vararg `x` of the frame; arg 0 as Param.
    Vararg,
    /// A global read (`s`: name).
    Global,
    /// An upvalue read (`x`: location); arg 0: what was there (NONE: unknown).
    Upval,
    UpvalWrite,
    /// A numeric for loop's index (`x`: loop id).
    LoopIdx,
    /// Result `x` of call node arg 0; arg 1: the callee's return value (NONE: none).
    Res,
    Arith,
    Unm,
    Not,
    Len,
    Concat,
    And,
    Or,
    /// A conditional jump on data (`op`: the jump op; `x`: 1 taken, 0 not, 2 unknown).
    Guard,
    /// A table made by the script (`x`: table id); args: the values of table.pack.
    TNew,
    /// t[key] (`x`: table id); args: key, the shadow of the slot (NONE: none).
    TRead,
    /// t[key] = v (`x`: table id); args: key, value.
    TWrite,
    /// A call; args: function, arguments. `x`: 0 script, 1 known builtin, 2 other C;
    /// `s`: the callee's name id (builtins).
    Call,
    /// A closure made by the script (`x`: function object id).
    Closure,
}

pub mod arith {
    pub const ADD: u8 = 0;
    pub const SUB: u8 = 1;
    pub const MUL: u8 = 2;
    pub const DIV: u8 = 3;
    pub const MOD: u8 = 4;
    pub const POW: u8 = 5;
    pub const IDIV: u8 = 6;
    pub fn sym(op: u8) -> &'static str {
        ["+", "-", "*", "/", "%", "^", "//"][op as usize % 7]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub kind: K,
    pub op: u8,
    /// The register the op wrote it to (0xff: none; names it by the local there).
    pub r: u8,
    pub nargs: u16,
    pub frame: u32,
    pub pc: u32,
    pub a: u32,
    pub x: u32,
    pub s: u32,
    pub val: Val,
}

#[derive(Clone, Debug, Default)]
pub struct ProtoDesc {
    pub line: i32,
    pub numparams: u32,
    pub vararg: bool,
    pub name: Option<String>,
    pub lines: Vec<u32>,
    /// (name, reg, startpc, endpc)
    pub locvars: Vec<(String, u32, u32, u32)>,
    pub upnames: Vec<String>,
}

impl ProtoDesc {
    pub fn line_at(&self, pc: u32) -> u32 {
        self.lines.get(pc as usize).copied().unwrap_or(0)
    }
    /// The local living in `reg` at `pc` (a value written at pc is named by
    /// the local that starts at pc + 1).
    pub fn local_at(&self, reg: u32, pc: u32) -> Option<&str> {
        self.locvars.iter().filter(|(_, r, s, e)| *r == reg && *s <= pc && pc < *e).map(|(n, ..)| n.as_str()).last()
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub serial: u32,
    pub parent: u32,
    pub closure: u32,
    pub proto: u32,
    pub tid: u32,
    pub base: u64,
    pub params: Vec<NodeId>,
    pub varargs: Vec<NodeId>,
    pub rets: Option<Vec<NodeId>>,
    /// The call node in the parent that made this frame (NONE: a callback or a root).
    pub call: NodeId,
    pub first: NodeId,
    pub last: NodeId,
    pub pc0: u32,
    pub unwound: bool,
}

#[derive(Clone, Debug)]
struct Pend {
    pc: u32,
    op: u8,
    insn: u32,
    args: Vec<NodeId>,
    x: u32,
    s: u32,
    /// The script frames that started while it ran (callbacks: pcall, gsub, __index).
    inner: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct FnDesc {
    pub is_c: bool,
    pub proto: u32,
    pub ptr: u64,
    pub cfunc: u64,
}

#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub args: Vec<NodeId>,
    pub frames: Vec<Frame>,
    pub strs: HashMap<u32, (Vec<u8>, usize)>,
    pub protos: HashMap<u32, ProtoDesc>,
    pub fns: HashMap<u32, FnDesc>,
    /// Table id -> its contents when the trace first used it (None: too big).
    pub snaps: HashMap<u32, Option<Vec<(Val, Val)>>>,
    /// Builtin / C function names by name id.
    pub names: Vec<String>,
    name_ids: HashMap<String, u32>,
    /// Upvalue location -> its name (from the reading proto's debug info).
    pub loc_names: HashMap<u32, String>,
    /// Loop id -> (frame, pc of the FORNPREP / FORNLOOP).
    pub loops: Vec<(u32, u32)>,
    /// Numeric for loops as the VM ran them, per frame: (FORNPREP pc, pc after
    /// the FORNLOOP, and per run of the loop: its limit's node and trip count).
    /// The emitter writes a loop's end from this (`#data` only when the limit
    /// really was a length; a constant limit stays a constant).
    pub forn: HashMap<u32, Vec<(u32, u32, Vec<(NodeId, u32)>)>>,
    /// Backward jumps the VM took, per frame: (pc, target). A while loop's
    /// condition lies inside one; an `if` in a numeric for does not.
    pub backs: HashMap<u32, Vec<(u32, u32)>>,
    pub cut: bool,
    pub ops: u64,
    // replay state
    serial_frame: HashMap<u32, u32>,
    frame_open: Vec<bool>,
    pend: HashMap<u32, Pend>,
    jump: HashMap<u32, (NodeId, u32)>,
    shadow: HashMap<u64, NodeId>,
    tshadow: HashMap<(u32, Val), NodeId>,
    objs: HashMap<u64, u32>,
    next_obj: u32,
    objptr: Vec<u64>,
    loc_ids: HashMap<u64, u32>,
    next_loc: u32,
    loop_ids: HashMap<(u32, u32), u32>,
    cnames: HashMap<u64, String>,
}

/// The builtin ids of the fast calls (Luau Bytecode.h LuauBuiltinFunction order).
const LBF: &[&str] = &[
    "", "assert", "math.abs", "math.acos", "math.asin", "math.atan2", "math.atan", "math.ceil", "math.cosh", "math.cos", "math.deg", "math.exp",
    "math.floor", "math.fmod", "math.frexp", "math.ldexp", "math.log10", "math.log", "math.max", "math.min", "math.modf", "math.pow", "math.rad",
    "math.sinh", "math.sin", "math.sqrt", "math.tanh", "math.tan", "bit32.arshift", "bit32.band", "bit32.bnot", "bit32.bor", "bit32.bxor",
    "bit32.btest", "bit32.extract", "bit32.lrotate", "bit32.lshift", "bit32.replace", "bit32.rrotate", "bit32.rshift", "type", "string.byte",
    "string.char", "string.len", "typeof", "string.sub", "math.clamp", "math.sign", "math.round", "rawset", "rawget", "rawequal",
    "table.insert", "table.unpack", "vector", "bit32.countlz", "bit32.countrz", "select", "rawlen", "bit32.extract", "getmetatable",
    "setmetatable", "tonumber", "tostring", "bit32.byteswap", "buffer.readi8", "buffer.readu8", "buffer.writeu8", "buffer.readi16",
    "buffer.readu16", "buffer.writeu16", "buffer.readi32", "buffer.readu32", "buffer.writeu32", "buffer.readf32", "buffer.writef32",
    "buffer.readf64", "buffer.writef64",
];
const LBF_EXTRACTK: u32 = 59;
const LBF_SELECT_VARARG: u32 = 57;

// Luau opcodes (Bytecode.h order).
pub mod lop {
    pub const LOADNIL: u8 = 2;
    pub const LOADB: u8 = 3;
    pub const LOADN: u8 = 4;
    pub const LOADK: u8 = 5;
    pub const MOVE: u8 = 6;
    pub const GETGLOBAL: u8 = 7;
    pub const SETGLOBAL: u8 = 8;
    pub const GETUPVAL: u8 = 9;
    pub const SETUPVAL: u8 = 10;
    pub const CLOSEUPVALS: u8 = 11;
    pub const GETIMPORT: u8 = 12;
    pub const GETTABLE: u8 = 13;
    pub const SETTABLE: u8 = 14;
    pub const GETTABLEKS: u8 = 15;
    pub const SETTABLEKS: u8 = 16;
    pub const GETTABLEN: u8 = 17;
    pub const SETTABLEN: u8 = 18;
    pub const NEWCLOSURE: u8 = 19;
    pub const NAMECALL: u8 = 20;
    pub const CALL: u8 = 21;
    pub const RETURN: u8 = 22;
    pub const JUMP: u8 = 23;
    pub const JUMPBACK: u8 = 24;
    pub const JUMPIF: u8 = 25;
    pub const JUMPIFNOT: u8 = 26;
    pub const JUMPIFEQ: u8 = 27;
    pub const JUMPIFLE: u8 = 28;
    pub const JUMPIFLT: u8 = 29;
    pub const JUMPIFNOTEQ: u8 = 30;
    pub const JUMPIFNOTLE: u8 = 31;
    pub const JUMPIFNOTLT: u8 = 32;
    pub const ADD: u8 = 33;
    pub const SUB: u8 = 34;
    pub const MUL: u8 = 35;
    pub const DIV: u8 = 36;
    pub const MOD: u8 = 37;
    pub const POW: u8 = 38;
    pub const ADDK: u8 = 39;
    pub const SUBK: u8 = 40;
    pub const MULK: u8 = 41;
    pub const DIVK: u8 = 42;
    pub const MODK: u8 = 43;
    pub const POWK: u8 = 44;
    pub const AND: u8 = 45;
    pub const OR: u8 = 46;
    pub const ANDK: u8 = 47;
    pub const ORK: u8 = 48;
    pub const CONCAT: u8 = 49;
    pub const NOT: u8 = 50;
    pub const MINUS: u8 = 51;
    pub const LENGTH: u8 = 52;
    pub const NEWTABLE: u8 = 53;
    pub const DUPTABLE: u8 = 54;
    pub const SETLIST: u8 = 55;
    pub const FORNPREP: u8 = 56;
    pub const FORNLOOP: u8 = 57;
    pub const FORGLOOP: u8 = 58;
    pub const FORGPREP_INEXT: u8 = 59;
    pub const FASTCALL3: u8 = 60;
    pub const FORGPREP_NEXT: u8 = 61;
    pub const NATIVECALL: u8 = 62;
    pub const GETVARARGS: u8 = 63;
    pub const DUPCLOSURE: u8 = 64;
    pub const PREPVARARGS: u8 = 65;
    pub const LOADKX: u8 = 66;
    pub const JUMPX: u8 = 67;
    pub const FASTCALL: u8 = 68;
    pub const COVERAGE: u8 = 69;
    pub const CAPTURE: u8 = 70;
    pub const SUBRK: u8 = 71;
    pub const DIVRK: u8 = 72;
    pub const FASTCALL1: u8 = 73;
    pub const FASTCALL2: u8 = 74;
    pub const FASTCALL2K: u8 = 75;
    pub const FORGPREP: u8 = 76;
    pub const JUMPXEQKNIL: u8 = 77;
    pub const JUMPXEQKB: u8 = 78;
    pub const JUMPXEQKN: u8 = 79;
    pub const JUMPXEQKS: u8 = 80;
    pub const IDIV: u8 = 81;
    pub const IDIVK: u8 = 82;
}

fn ia(i: u32) -> u32 {
    (i >> 8) & 0xff
}
fn ib(i: u32) -> u32 {
    (i >> 16) & 0xff
}
fn ic(i: u32) -> u32 {
    (i >> 24) & 0xff
}
fn id(i: u32) -> i32 {
    (i as i32) >> 16
}
fn ie(i: u32) -> i32 {
    (i as i32) >> 8
}

/// The target pc of a jump op at `pc` (None: not a jump).
pub fn jump_target(op: u8, insn: u32, pc: u32) -> Option<u32> {
    use lop::*;
    let t = match op {
        JUMP | JUMPBACK | JUMPIF | JUMPIFNOT | JUMPIFEQ | JUMPIFLE | JUMPIFLT | JUMPIFNOTEQ | JUMPIFNOTLE | JUMPIFNOTLT | JUMPXEQKNIL | JUMPXEQKB
        | JUMPXEQKN | JUMPXEQKS => pc as i64 + 1 + id(insn) as i64,
        JUMPX => pc as i64 + 1 + ie(insn) as i64,
        _ => return None,
    };
    Some(t.max(0) as u32)
}

struct Rd<'a> {
    w: &'a [u64],
    i: usize,
}

impl<'a> Rd<'a> {
    fn next(&mut self) -> u64 {
        let v = self.w.get(self.i).copied().unwrap_or(0);
        self.i += 1;
        v
    }
}

impl Graph {
    pub fn new(cnames: HashMap<u64, String>) -> Graph {
        Graph { cnames, ..Default::default() }
    }

    pub fn str_bytes(&self, id: u32) -> Option<&[u8]> {
        self.strs.get(&id).filter(|(b, n)| b.len() == *n).map(|(b, _)| b.as_slice())
    }
    pub fn str_len(&self, id: u32) -> usize {
        self.strs.get(&id).map(|(_, n)| *n).unwrap_or(0)
    }
    pub fn node(&self, n: NodeId) -> &Node {
        &self.nodes[n as usize]
    }
    pub fn args_of(&self, n: NodeId) -> &[NodeId] {
        let nd = &self.nodes[n as usize];
        &self.args[nd.a as usize..nd.a as usize + nd.nargs as usize]
    }
    pub fn arg(&self, n: NodeId, i: usize) -> NodeId {
        self.args_of(n).get(i).copied().unwrap_or(NONE)
    }
    pub fn name(&self, id: u32) -> &str {
        self.names.get(id as usize).map(String::as_str).unwrap_or("")
    }
    pub fn name_id(&mut self, s: &str) -> u32 {
        if let Some(i) = self.name_ids.get(s) {
            return *i;
        }
        let i = self.names.len() as u32;
        self.names.push(s.to_string());
        self.name_ids.insert(s.to_string(), i);
        i
    }
    pub fn fn_name(&self, obj: u32) -> Option<&str> {
        let ptr = *self.objptr.get(obj as usize)?;
        self.cnames.get(&ptr).map(String::as_str)
    }
    pub fn proto_of_frame(&self, f: u32) -> Option<&ProtoDesc> {
        self.protos.get(&self.frames.get(f as usize)?.proto)
    }

    fn add(&mut self, kind: K, op: u8, frame: u32, pc: u32, args: &[NodeId], x: u32, s: u32, val: Val) -> NodeId {
        let a = self.args.len() as u32;
        self.args.extend_from_slice(args);
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node { kind, op, r: 0xff, nargs: args.len() as u16, frame, pc, a, x, s, val });
        if (frame as usize) < self.frames.len() {
            let f = &mut self.frames[frame as usize];
            if f.first == NONE {
                f.first = id;
            }
            f.last = id;
        }
        id
    }

    fn obj(&mut self, ptr: u64) -> u32 {
        if let Some(o) = self.objs.get(&ptr) {
            return *o;
        }
        let o = self.next_obj;
        self.next_obj += 1;
        self.objs.insert(ptr, o);
        self.objptr.push(ptr);
        o
    }

    fn val(&mut self, r: &mut Rd) -> Val {
        let a = r.next();
        let b = r.next();
        let tt = (a & 0xff) as u8;
        match tt {
            T_TABLE | T_FN | T_UDATA | T_THREAD | T_BUF => Val { tt, bits: self.obj(b) as u64 },
            _ => Val { tt, bits: b },
        }
    }

    fn vals(&mut self, r: &mut Rd, n: usize) -> Vec<Val> {
        (0..n).map(|_| self.val(r)).collect()
    }

    fn loc(&mut self, addr: u64) -> u32 {
        if let Some(l) = self.loc_ids.get(&addr) {
            return *l;
        }
        let l = self.next_loc;
        self.next_loc += 1;
        self.loc_ids.insert(addr, l);
        l
    }

    /// A read of the slot at `addr` that the VM saw holding `v`.
    fn rd(&mut self, addr: u64, v: Val, frame: u32, pc: u32) -> NodeId {
        if let Some(&n) = self.shadow.get(&addr) {
            if self.nodes[n as usize].val == v {
                return n;
            }
        }
        let n = self.add(K::Unknown, 0, frame, pc, &[], 0, 0, v);
        self.shadow.insert(addr, n);
        n
    }

    fn reg_addr(&self, f: u32, r: u32) -> u64 {
        self.frames[f as usize].base.wrapping_add(16 * r as u64)
    }
    fn rd_reg(&mut self, f: u32, r: u32, v: Val, pc: u32) -> NodeId {
        let a = self.reg_addr(f, r);
        self.rd(a, v, f, pc)
    }
    fn wr_reg(&mut self, f: u32, r: u32, n: NodeId) {
        let a = self.reg_addr(f, r);
        let nd = &mut self.nodes[n as usize];
        if nd.r == 0xff && nd.frame == f && r < 0xff {
            nd.r = r as u8;
        }
        self.shadow.insert(a, n);
    }
    fn lit(&mut self, f: u32, pc: u32, v: Val) -> NodeId {
        self.add(K::Lit, 0, f, pc, &[], 0, 0, v)
    }

    fn table_read(&mut self, f: u32, pc: u32, t: Val, key: NodeId, kv: Val, v: Val) -> NodeId {
        if t.tt != T_TABLE {
            // A userdata / string index: a value from outside.
            return self.add(K::Unknown, 0, f, pc, &[key], 0, 0, v);
        }
        let tid = t.bits as u32;
        let fwd = match self.tshadow.get(&(tid, kv)) {
            Some(&n) if self.nodes[n as usize].val == v => n,
            _ => NONE,
        };
        let n = self.add(K::TRead, 0, f, pc, &[key, fwd], tid, 0, v);
        if fwd == NONE {
            self.tshadow.insert((tid, kv), n);
        }
        n
    }

    fn table_write(&mut self, f: u32, pc: u32, t: Val, key: NodeId, kv: Val, val: NodeId) {
        if t.tt != T_TABLE {
            return;
        }
        let tid = t.bits as u32;
        let v = self.nodes[val as usize].val;
        self.add(K::TWrite, 0, f, pc, &[key, val], tid, 0, v);
        self.tshadow.insert((tid, kv), val);
    }

    fn fn_class(&self, fv: Val) -> (u32, String) {
        if fv.tt != T_FN {
            return (2, String::new());
        }
        let obj = fv.bits as u32;
        match self.fns.get(&obj) {
            Some(d) if !d.is_c => (0, String::new()),
            _ => match self.fn_name(obj) {
                Some(n) => (1, n.to_string()),
                None => (2, String::new()),
            },
        }
    }

    /// Replays the stream.
    pub fn build(&mut self, w: &[u64]) {
        self.prepass(w);
        let mut r = Rd { w, i: 0 };
        let mut steps = 0u32;
        while r.i < w.len() {
            steps = steps.wrapping_add(1);
            if steps & 0xffff == 0 && super::over() {
                // Out of time: what is built so far (a cut).
                self.cut = true;
                break;
            }
            let w0 = r.next();
            let kind = (w0 & 0xff) as u8;
            let nv = ((w0 >> 8) & 0xff) as usize;
            match kind {
                1 => self.on_enter(&mut r, w0, nv),
                2 => self.on_op(&mut r, w0, nv),
                3 => self.on_post(&mut r, w0, nv),
                4 => {
                    let w1 = r.next();
                    let stored = (w1 >> 32) as usize;
                    r.i += stored.div_ceil(8);
                }
                5 => {
                    let ptr = r.next();
                    let cf = r.next();
                    // A first sight: a fresh identity (the address may be reused).
                    self.objs.remove(&ptr);
                    let obj = self.obj(ptr);
                    self.fns.insert(obj, FnDesc { is_c: (w0 >> 8) & 1 != 0, proto: (w0 >> 32) as u32, ptr, cfunc: cf });
                }
                6 => {
                    let n = (w0 >> 32) as u32;
                    let ptr = r.next();
                    let _mt = r.next();
                    let tid = self.obj(ptr);
                    if n == u32::MAX {
                        self.snaps.insert(tid, None);
                    } else {
                        let mut v = Vec::with_capacity(n as usize);
                        for _ in 0..n {
                            let k = self.val(&mut r);
                            let x = self.val(&mut r);
                            v.push((k, x));
                        }
                        self.snaps.entry(tid).or_insert(Some(v));
                    }
                }
                7 => {
                    let ptr = r.next();
                    if (w0 >> 8) & 1 == 0 {
                        self.objs.remove(&ptr);
                    }
                }
                8 => self.skip_proto(&mut r),
                9 => {
                    let old = r.next();
                    let new = r.next();
                    if let Some(n) = self.shadow.get(&old).copied() {
                        self.shadow.insert(new, n);
                    }
                    if let Some(l) = self.loc_ids.get(&old).copied() {
                        self.loc_ids.insert(new, l);
                        self.loc_ids.remove(&old);
                    }
                }
                10 => {
                    self.cut = true;
                    break;
                }
                11 => {
                    let s = r.next() as u32;
                    if let Some(&f) = self.serial_frame.get(&s) {
                        self.frames[f as usize].unwound = true;
                        self.frame_open[f as usize] = false;
                        self.pend.remove(&f);
                    }
                }
                12 => {
                    let s = r.next() as u32;
                    let nb = r.next();
                    if let Some(&f) = self.serial_frame.get(&s) {
                        let np = self.frames[f as usize].params.len() as u32;
                        self.frames[f as usize].base = nb;
                        for i in 0..np {
                            let p = self.frames[f as usize].params[i as usize];
                            self.wr_reg(f, i, p);
                        }
                    }
                }
                13 => {
                    let old = r.next();
                    let new = r.next();
                    let size = r.next();
                    let moved: Vec<(u64, NodeId)> = self.shadow.iter().filter(|(a, _)| **a >= old && **a < old + size).map(|(a, n)| (*a, *n)).collect();
                    for (a, n) in moved {
                        self.shadow.remove(&a);
                        self.shadow.insert(a - old + new, n);
                    }
                    for f in self.frames.iter_mut() {
                        if f.base >= old && f.base < old + size {
                            f.base = f.base - old + new;
                        }
                    }
                }
                _ => break,
            }
        }
        // Frames still open: their guards' outcomes are unknown (2).
    }

    fn prepass(&mut self, w: &[u64]) {
        let mut r = Rd { w, i: 0 };
        while r.i < w.len() {
            let w0 = r.next();
            let kind = (w0 & 0xff) as u8;
            let nv = ((w0 >> 8) & 0xff) as usize;
            match kind {
                1 => r.i += 5 + 2 * nv,
                2 => r.i += 2 + 2 * nv,
                3 => r.i += 1 + 2 * nv,
                4 => {
                    let id = (w0 >> 32) as u32;
                    let w1 = r.next();
                    let len = (w1 & 0xffff_ffff) as usize;
                    let stored = (w1 >> 32) as usize;
                    let nw = stored.div_ceil(8);
                    let mut b = Vec::with_capacity(stored);
                    for k in 0..nw {
                        b.extend_from_slice(&r.w.get(r.i + k).copied().unwrap_or(0).to_le_bytes());
                    }
                    b.truncate(stored);
                    r.i += nw;
                    self.strs.insert(id, (b, len));
                }
                5 => r.i += 2,
                6 => {
                    let n = (w0 >> 32) as u32;
                    r.i += 2;
                    if n != u32::MAX {
                        r.i += 4 * n as usize;
                    }
                }
                7 => r.i += 1,
                8 => {
                    let id = (w0 >> 32) as u32;
                    let w1 = r.next();
                    let w2 = r.next();
                    let w3 = r.next();
                    let sizecode = (w2 & 0xffff_ffff) as usize;
                    let nloc = (w2 >> 32) as usize;
                    let nups = ((w1 >> 48) & 0xff) as usize;
                    let mut lines = Vec::with_capacity(sizecode);
                    for _ in 0..sizecode.div_ceil(2) {
                        let x = r.next();
                        lines.push((x & 0xffff_ffff) as u32);
                        lines.push((x >> 32) as u32);
                    }
                    lines.truncate(sizecode);
                    let sname = |g: &Graph, id: u32| g.strs.get(&id).map(|(b, _)| String::from_utf8_lossy(b).into_owned());
                    let mut locvars = Vec::new();
                    for _ in 0..nloc {
                        let a = r.next();
                        let b = r.next();
                        if let Some(n) = sname(self, (a & 0xffff_ffff) as u32) {
                            locvars.push((n, ((a >> 32) & 0xff) as u32, (b & 0xffff_ffff) as u32, (b >> 32) as u32));
                        }
                    }
                    let mut upnames = Vec::new();
                    for _ in 0..nups {
                        let a = r.next();
                        upnames.push(sname(self, a as u32).unwrap_or_default());
                    }
                    let name = sname(self, (w3 & 0xffff_ffff) as u32).filter(|s| !s.is_empty());
                    self.protos.insert(
                        id,
                        ProtoDesc {
                            line: (w1 & 0xffff_ffff) as u32 as i32,
                            numparams: ((w1 >> 32) & 0xff) as u32,
                            vararg: (w1 >> 40) & 0xff != 0,
                            name,
                            lines,
                            locvars,
                            upnames,
                        },
                    );
                }
                9 => r.i += 2,
                10 => {}
                11 => r.i += 1,
                12 => r.i += 2,
                13 => r.i += 3,
                _ => break,
            }
        }
    }

    fn skip_proto(&mut self, r: &mut Rd) {
        let w1 = r.next();
        let w2 = r.next();
        let _w3 = r.next();
        let sizecode = (w2 & 0xffff_ffff) as usize;
        let nloc = (w2 >> 32) as usize;
        let nups = ((w1 >> 48) & 0xff) as usize;
        r.i += sizecode.div_ceil(2) + 2 * nloc + nups;
    }

    fn on_enter(&mut self, r: &mut Rd, w0: u64, nv: usize) {
        let pc0 = (w0 >> 32) as u32;
        let w1 = r.next();
        let serial = (w1 & 0xffff_ffff) as u32;
        let pserial = (w1 >> 32) as u32;
        let cl = r.next();
        let w3 = r.next();
        let base = r.next();
        let _w5 = r.next();
        let args = self.vals(r, nv);
        let closure = self.obj(cl);
        let proto = (w3 & 0xffff_ffff) as u32;
        let tid = (w3 >> 32) as u32;
        let parent = self.serial_frame.get(&pserial).copied().unwrap_or(NONE);
        let fidx = self.frames.len() as u32;
        self.frames.push(Frame {
            serial,
            parent,
            closure,
            proto,
            tid,
            base,
            params: Vec::new(),
            varargs: Vec::new(),
            rets: None,
            call: NONE,
            first: NONE,
            last: NONE,
            pc0,
            unwound: false,
        });
        self.frame_open.push(true);
        self.serial_frame.insert(serial, fidx);
        // The call that made it: the parent's pending CALL of this closure.
        let mut src: Vec<NodeId> = Vec::new();
        if parent != NONE {
            let info = self.pend.get_mut(&parent).map(|p| {
                p.inner.push(fidx);
                (p.op, p.args.clone(), p.x)
            });
            if let Some((pop, pargs, px)) = info {
                if pop == lop::CALL && !pargs.is_empty() {
                    let callee = self.nodes[pargs[0] as usize].val;
                    if callee.tt == T_FN && callee.bits as u32 == closure && px != NONE {
                        src = pargs[1..].to_vec();
                        self.frames[fidx as usize].call = px;
                    } else if callee.tt == T_FN && pargs.len() >= 2 {
                        // pcall(f, ...) / xpcall: the arguments after f.
                        let name = self.fn_name(callee.bits as u32).unwrap_or("").to_string();
                        let fv = self.nodes[pargs[1] as usize].val;
                        if (name == "pcall" || name == "ypcall") && fv.tt == T_FN && fv.bits as u32 == closure {
                            src = pargs[2..].to_vec();
                        }
                    }
                } else if pop == lop::FORGLOOP && pargs.len() >= 3 {
                    src = vec![pargs[1], pargs[2]];
                }
            }
        }
        let (np, vararg) = self.protos.get(&proto).map(|p| (p.numparams as usize, p.vararg)).unwrap_or((nv, false));
        for (i, v) in args.iter().enumerate() {
            let s = src.get(i).copied().filter(|s| self.nodes[*s as usize].val == *v).unwrap_or(NONE);
            if i < np || !vararg {
                let n = self.add(K::Param, 0, fidx, pc0, &[s], i as u32, 0, *v);
                self.frames[fidx as usize].params.push(n);
                self.wr_reg(fidx, i as u32, n);
            } else {
                let n = self.add(K::Vararg, 0, fidx, pc0, &[s], (i - np) as u32, 0, *v);
                self.frames[fidx as usize].varargs.push(n);
            }
        }
    }

    fn settle_jump(&mut self, f: u32, pc: u32) {
        if let Some((g, target)) = self.jump.remove(&f) {
            self.nodes[g as usize].x = (pc == target) as u32;
        }
    }

    fn on_op(&mut self, r: &mut Rd, w0: u64, nv: usize) {
        use lop::*;
        let op = ((w0 >> 16) & 0xff) as u8;
        let pc = (w0 >> 32) as u32;
        let w1 = r.next();
        let serial = (w1 & 0xffff_ffff) as u32;
        let extra = (w1 >> 32) as u32;
        let w2 = r.next();
        let insn = (w2 & 0xffff_ffff) as u32;
        let aux = (w2 >> 32) as u32;
        let v = self.vals(r, nv);
        let Some(&f) = self.serial_frame.get(&serial) else { return };
        self.ops += 1;
        self.settle_jump(f, pc);
        // A pending op whose POST never came (a fast call's fallback, an error).
        self.pend.remove(&f);
        let (a, b, c) = (ia(insn), ib(insn), ic(insn));
        let g = |i: usize| v.get(i).copied().unwrap_or(Val::NIL);
        let mut pend = |s: &mut Graph, args: Vec<NodeId>, x: u32, sname: u32| {
            s.pend.insert(f, Pend { pc, op, insn, args, x, s: sname, inner: Vec::new() });
        };
        match op {
            MOVE => {
                let n = self.rd_reg(f, b, g(0), pc);
                self.wr_reg(f, a, n);
            }
            LOADNIL | LOADB | LOADN | LOADK | LOADKX | GETIMPORT | NEWCLOSURE | DUPCLOSURE | NEWTABLE | DUPTABLE => pend(self, vec![], 0, 0),
            GETGLOBAL => {
                let name = match g(0) {
                    Val { tt: T_STR, bits } => {
                        let s = self.str_bytes(bits as u32).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
                        self.name_id(&s)
                    }
                    _ => 0,
                };
                pend(self, vec![], 0, name)
            }
            SETGLOBAL => {}
            GETUPVAL => {
                let addr = g(1).bits;
                let loc = self.loc(addr);
                if let Some(nm) = self.protos.get(&self.frames[f as usize].proto).and_then(|p| p.upnames.get(b as usize)).filter(|s| !s.is_empty()) {
                    self.loc_names.entry(loc).or_insert_with(|| nm.clone());
                }
                let src = match self.shadow.get(&addr) {
                    Some(&n) if self.nodes[n as usize].val == g(0) => n,
                    _ => NONE,
                };
                let n = self.add(K::Upval, 0, f, pc, &[src], loc, 0, g(0));
                if src == NONE {
                    self.shadow.insert(addr, n);
                }
                self.wr_reg(f, a, n);
            }
            SETUPVAL => {
                let addr = g(1).bits;
                let loc = self.loc(addr);
                if let Some(nm) = self.protos.get(&self.frames[f as usize].proto).and_then(|p| p.upnames.get(b as usize)).filter(|s| !s.is_empty()) {
                    self.loc_names.entry(loc).or_insert_with(|| nm.clone());
                }
                let val = self.rd_reg(f, a, g(0), pc);
                self.add(K::UpvalWrite, 0, f, pc, &[val], loc, 0, g(0));
                self.shadow.insert(addr, val);
            }
            GETTABLE | GETTABLEKS | GETTABLEN => {
                let t = g(0);
                let key = if op == GETTABLE { self.rd_reg(f, c, g(1), pc) } else { self.lit(f, pc, g(1)) };
                let tn = self.rd_reg(f, b, t, pc);
                pend(self, vec![tn, key], 0, 0)
            }
            SETTABLE | SETTABLEKS | SETTABLEN => {
                let key = if op == SETTABLE { self.rd_reg(f, c, g(1), pc) } else { self.lit(f, pc, g(1)) };
                let _tn = self.rd_reg(f, b, g(0), pc);
                let val = self.rd_reg(f, a, g(2), pc);
                self.table_write(f, pc, g(0), key, g(1), val);
            }
            NAMECALL => {
                let selfn = self.rd_reg(f, b, g(0), pc);
                let key = self.lit(f, pc, g(1));
                pend(self, vec![selfn, key], 0, 0)
            }
            CALL => {
                let mut args = Vec::with_capacity(v.len());
                for (i, x) in v.iter().enumerate() {
                    args.push(self.rd_reg(f, a + i as u32, *x, pc));
                }
                let (cls, name) = self.fn_class(g(0));
                let sid = if name.is_empty() { 0 } else { self.name_id(&name) };
                let cnode = self.add(K::Call, 0, f, pc, &args, cls, sid, Val::NIL);
                pend(self, args, cnode, sid)
            }
            RETURN => {
                let mut rets = Vec::with_capacity(v.len());
                for (i, x) in v.iter().enumerate() {
                    rets.push(self.rd_reg(f, a + i as u32, *x, pc));
                }
                self.frames[f as usize].rets = Some(rets);
                self.frame_open[f as usize] = false;
            }
            JUMP | JUMPBACK | JUMPX => {
                if let Some(t) = jump_target(op, insn, pc) {
                    self.note_back(f, pc, t);
                }
            }
            JUMPIF | JUMPIFNOT | JUMPXEQKNIL | JUMPXEQKB | JUMPXEQKN | JUMPXEQKS | JUMPIFEQ | JUMPIFLE | JUMPIFLT | JUMPIFNOTEQ | JUMPIFNOTLE | JUMPIFNOTLT => {
                let x = self.rd_reg(f, a, g(0), pc);
                let mut args = vec![x];
                match op {
                    JUMPIFEQ | JUMPIFLE | JUMPIFLT | JUMPIFNOTEQ | JUMPIFNOTLE | JUMPIFNOTLT => args.push(self.rd_reg(f, aux & 0xff, g(1), pc)),
                    JUMPXEQKB | JUMPXEQKN | JUMPXEQKS => args.push(self.lit(f, pc, g(1))),
                    JUMPXEQKNIL => args.push(self.lit(f, pc, Val::NIL)),
                    _ => {}
                }
                // NOT bit of the JUMPXEQK* ops is in aux's high bit.
                let s = if matches!(op, JUMPXEQKNIL | JUMPXEQKB | JUMPXEQKN | JUMPXEQKS) { (aux >> 31) & 1 } else { 0 };
                let gn = self.add(K::Guard, op, f, pc, &args, 2, s, Val::NIL);
                if let Some(t) = jump_target(op, insn, pc) {
                    self.jump.insert(f, (gn, t));
                    self.note_back(f, pc, t);
                }
            }
            ADD | SUB | MUL | DIV | MOD | POW | IDIV | AND | OR => {
                let x = self.rd_reg(f, b, g(0), pc);
                let y = self.rd_reg(f, c, g(1), pc);
                pend(self, vec![x, y], 0, 0)
            }
            ADDK | SUBK | MULK | DIVK | MODK | POWK | IDIVK | ANDK | ORK => {
                let x = self.rd_reg(f, b, g(0), pc);
                let y = self.lit(f, pc, g(1));
                pend(self, vec![x, y], 0, 0)
            }
            SUBRK | DIVRK => {
                let x = self.lit(f, pc, g(0));
                let y = self.rd_reg(f, c, g(1), pc);
                pend(self, vec![x, y], 0, 0)
            }
            CONCAT => {
                let mut args = Vec::new();
                for (i, x) in v.iter().enumerate() {
                    args.push(self.rd_reg(f, b + i as u32, *x, pc));
                }
                pend(self, args, 0, 0)
            }
            NOT | MINUS | LENGTH => {
                let x = self.rd_reg(f, b, g(0), pc);
                pend(self, vec![x], 0, 0)
            }
            SETLIST => {
                let t = g(0);
                let start = g(1).as_num().unwrap_or(1.0);
                let _tn = self.rd_reg(f, a, t, pc);
                for i in 2..v.len() {
                    let val = self.rd_reg(f, b + (i - 2) as u32, v[i], pc);
                    let kv = Val::num(start + (i - 2) as f64);
                    let key = self.lit(f, pc, kv);
                    self.table_write(f, pc, t, key, kv, val);
                }
            }
            FORNPREP => {
                // The limit's provenance (no new node: an unseen limit is left out).
                let addr = self.reg_addr(f, a);
                let lim = self.shadow.get(&addr).copied().filter(|n| self.nodes[*n as usize].val == g(0));
                if let (Some(n), Some(lv), Some(st), Some(i0)) = (lim, g(0).as_num(), g(1).as_num(), g(2).as_num()) {
                    let trips = if st != 0.0 { ((lv - i0) / st).floor() + 1.0 } else { 0.0 };
                    let trips = if trips.is_finite() && trips > 0.0 && trips < 4e9 { trips as u32 } else { 0 };
                    let end = (pc as i64 + 1 + id(insn) as i64).max(0) as u32;
                    let v = self.forn.entry(f).or_default();
                    match v.iter_mut().find(|e| e.0 == pc) {
                        Some(e) => {
                            if e.2.len() < 64 {
                                e.2.push((n, trips));
                            }
                        }
                        None => v.push((pc, end, vec![(n, trips)])),
                    }
                }
                let lid = self.loop_id(f, pc);
                let n = self.add(K::LoopIdx, 0, f, pc, &[], lid, 0, g(2));
                self.wr_reg(f, a + 2, n);
            }
            FORNLOOP => {
                // The target of FORNLOOP is the loop's body; its FORNPREP is before.
                let body = jump_target(JUMP, insn, pc).unwrap_or(pc);
                let lid = self.loop_id(f, body);
                pend(self, vec![], lid, 0)
            }
            FORGPREP | FORGPREP_INEXT | FORGPREP_NEXT => {
                let x = self.rd_reg(f, a, g(0), pc);
                let y = self.rd_reg(f, a + 1, g(1), pc);
                let z = self.rd_reg(f, a + 2, g(2), pc);
                pend(self, vec![x, y, z], 0, 0)
            }
            FORGLOOP => {
                let x = self.rd_reg(f, a, g(0), pc);
                let y = self.rd_reg(f, a + 1, g(1), pc);
                let z = self.rd_reg(f, a + 2, g(2), pc);
                pend(self, vec![x, y, z], 0, 0)
            }
            GETVARARGS => pend(self, vec![], 0, 0),
            FASTCALL | FASTCALL1 | FASTCALL2 | FASTCALL2K | FASTCALL3 => {
                let bfid = a;
                let ca = extra;
                let mut args = Vec::new();
                match op {
                    FASTCALL => {
                        for (i, x) in v.iter().enumerate() {
                            args.push(self.rd_reg(f, ca + 1 + i as u32, *x, pc));
                        }
                    }
                    FASTCALL1 => args.push(self.rd_reg(f, b, g(0), pc)),
                    FASTCALL2 => {
                        args.push(self.rd_reg(f, b, g(0), pc));
                        args.push(self.rd_reg(f, aux & 0xff, g(1), pc));
                    }
                    FASTCALL2K => {
                        args.push(self.rd_reg(f, b, g(0), pc));
                        args.push(self.lit(f, pc, g(1)));
                    }
                    FASTCALL3 => {
                        args.push(self.rd_reg(f, b, g(0), pc));
                        args.push(self.rd_reg(f, aux & 0xff, g(1), pc));
                        args.push(self.rd_reg(f, (aux >> 8) & 0xff, g(2), pc));
                    }
                    _ => {}
                }
                if bfid == LBF_EXTRACTK && args.len() == 2 {
                    let k = self.nodes[args[1] as usize].val.as_num().unwrap_or(0.0) as u32;
                    let fld = self.lit(f, pc, Val::num((k & 31) as f64));
                    let wid = self.lit(f, pc, Val::num(((k >> 5) + 1) as f64));
                    args = vec![args[0], fld, wid];
                }
                let name = LBF.get(bfid as usize).copied().unwrap_or("");
                if name.is_empty() || bfid == LBF_SELECT_VARARG {
                    return;
                }
                let sid = self.name_id(name);
                pend(self, args, ca, sid)
            }
            CLOSEUPVALS | PREPVARARGS => {}
            _ => {
                // Unmodelled: forget the frame's registers (their next reads are leaves).
            }
        }
    }

    fn note_back(&mut self, f: u32, pc: u32, t: u32) {
        if t <= pc {
            let v = self.backs.entry(f).or_default();
            if v.len() < 256 && !v.contains(&(pc, t)) {
                v.push((pc, t));
            }
        }
    }

    /// Whether `pc` of frame `f` lies inside a loop closed by a backward jump.
    pub fn in_back_loop(&self, f: u32, pc: u32) -> bool {
        self.backs.get(&f).is_some_and(|v| v.iter().any(|(from, to)| *to <= pc && pc < *from))
    }

    fn loop_id(&mut self, f: u32, pc: u32) -> u32 {
        let key = (f, pc);
        if let Some(l) = self.loop_ids.get(&key) {
            return *l;
        }
        let l = self.loops.len() as u32;
        self.loops.push(key);
        self.loop_ids.insert(key, l);
        l
    }

    fn on_post(&mut self, r: &mut Rd, w0: u64, nv: usize) {
        use lop::*;
        let pc = (w0 >> 32) as u32;
        let serial = (r.next() & 0xffff_ffff) as u32;
        let v = self.vals(r, nv);
        let Some(&f) = self.serial_frame.get(&serial) else { return };
        let Some(p) = self.pend.remove(&f) else { return };
        if p.pc != pc {
            return;
        }
        let a = ia(p.insn);
        let g = |i: usize| v.get(i).copied().unwrap_or(Val::NIL);
        match p.op {
            LOADNIL | LOADB | LOADN | LOADK | LOADKX => {
                let n = self.lit(f, pc, g(0));
                self.wr_reg(f, a, n);
            }
            GETIMPORT => {
                let n = self.add(K::Global, 0, f, pc, &[], 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            GETGLOBAL => {
                let n = self.add(K::Global, 0, f, pc, &[], 0, p.s, g(0));
                self.wr_reg(f, a, n);
            }
            NEWCLOSURE | DUPCLOSURE => {
                let n = self.add(K::Closure, 0, f, pc, &[], g(0).bits as u32, 0, g(0));
                self.wr_reg(f, a, n);
            }
            NEWTABLE | DUPTABLE => {
                let t = g(0);
                if t.tt == T_TABLE {
                    let tid = t.bits as u32;
                    self.tshadow.retain(|(k, _), _| *k != tid);
                    self.snaps.insert(tid, Some(Vec::new()));
                }
                let n = self.add(K::TNew, 0, f, pc, &[], t.bits as u32, 0, t);
                self.wr_reg(f, a, n);
            }
            GETTABLE | GETTABLEKS | GETTABLEN => {
                let t = self.nodes[p.args[0] as usize].val;
                let kv = self.nodes[p.args[1] as usize].val;
                let n = self.result_of_inner(&p, g(0)).unwrap_or(NONE);
                let n = if n != NONE { n } else { self.table_read(f, pc, t, p.args[1], kv, g(0)) };
                self.wr_reg(f, a, n);
            }
            NAMECALL => {
                let t = self.nodes[p.args[0] as usize].val;
                let kv = self.nodes[p.args[1] as usize].val;
                let fnode = if t.tt == T_TABLE {
                    self.table_read(f, pc, t, p.args[1], kv, g(0))
                } else {
                    self.add(K::Global, 0, f, pc, &[], 0, 0, g(0))
                };
                self.wr_reg(f, a, fnode);
                self.wr_reg(f, a + 1, p.args[0]);
            }
            CALL => self.post_call(f, pc, &p, &v),
            ADD | SUB | MUL | DIV | MOD | POW | IDIV | ADDK | SUBK | MULK | DIVK | MODK | POWK | IDIVK | SUBRK | DIVRK => {
                let ar = match p.op {
                    ADD | ADDK => arith::ADD,
                    SUB | SUBK | SUBRK => arith::SUB,
                    MUL | MULK => arith::MUL,
                    DIV | DIVK | DIVRK => arith::DIV,
                    MOD | MODK => arith::MOD,
                    POW | POWK => arith::POW,
                    _ => arith::IDIV,
                };
                let n = self.result_of_inner(&p, g(0)).unwrap_or(NONE);
                let n = if n != NONE { n } else { self.add(K::Arith, ar, f, pc, &p.args, 0, 0, g(0)) };
                self.wr_reg(f, a, n);
            }
            AND | ANDK => {
                let n = self.add(K::And, 0, f, pc, &p.args, 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            OR | ORK => {
                let n = self.add(K::Or, 0, f, pc, &p.args, 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            CONCAT => {
                let n = self.add(K::Concat, 0, f, pc, &p.args, 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            NOT => {
                let n = self.add(K::Not, 0, f, pc, &p.args, 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            MINUS => {
                let n = self.add(K::Unm, 0, f, pc, &p.args, 0, 0, g(0));
                self.wr_reg(f, a, n);
            }
            LENGTH => {
                let n = self.result_of_inner(&p, g(0)).unwrap_or(NONE);
                let n = if n != NONE { n } else { self.add(K::Len, 0, f, pc, &p.args, 0, 0, g(0)) };
                self.wr_reg(f, a, n);
            }
            FORNLOOP => {
                let n = self.add(K::LoopIdx, 0, f, pc, &[], p.x, 0, g(0));
                self.wr_reg(f, a + 2, n);
            }
            FORGPREP | FORGPREP_INEXT | FORGPREP_NEXT => {
                for i in 0..3 {
                    let x = v.get(i).copied().unwrap_or(Val::NIL);
                    let n = if x == self.nodes[p.args[i] as usize].val { p.args[i] } else { self.add(K::Unknown, 0, f, pc, &[], 0, 0, x) };
                    self.wr_reg(f, a + i as u32, n);
                }
            }
            FORGLOOP => {
                let gen = self.nodes[p.args[0] as usize].val;
                let st = self.nodes[p.args[1] as usize].val;
                let c_iter = gen.tt == T_FN && self.fns.get(&(gen.bits as u32)).is_some_and(|d| d.is_c);
                let table = if gen.tt == T_TABLE { gen } else if c_iter && st.tt == T_TABLE { st } else { Val::NIL };
                if table.tt == T_TABLE && v.len() >= 2 && v[0].tt != T_NIL {
                    let lid = self.loop_id(f, pc);
                    let k = self.add(K::LoopIdx, 0, f, pc, &[], lid, 0, v[0]);
                    let val = self.table_read(f, pc, table, k, v[0], v[1]);
                    self.wr_reg(f, a + 3, k);
                    self.wr_reg(f, a + 4, val);
                    for i in 2..v.len() {
                        let n = self.add(K::Unknown, 0, f, pc, &[], 0, 0, v[i]);
                        self.wr_reg(f, a + 3 + i as u32, n);
                    }
                } else {
                    let rets = p.inner.last().and_then(|fi| self.frames[*fi as usize].rets.clone()).unwrap_or_default();
                    for (i, x) in v.iter().enumerate() {
                        let n = match rets.get(i) {
                            Some(&s) if self.nodes[s as usize].val == *x => s,
                            _ => self.add(K::Unknown, 0, f, pc, &[], 0, 0, *x),
                        };
                        self.wr_reg(f, a + 3 + i as u32, n);
                    }
                }
            }
            GETVARARGS => {
                let va = self.frames[f as usize].varargs.clone();
                for (i, x) in v.iter().enumerate() {
                    let n = match va.get(i) {
                        Some(&s) if self.nodes[s as usize].val == *x => s,
                        _ => self.add(K::Unknown, 0, f, pc, &[], 0, 0, *x),
                    };
                    self.wr_reg(f, a + i as u32, n);
                }
            }
            FASTCALL | FASTCALL1 | FASTCALL2 | FASTCALL2K | FASTCALL3 => {
                // Results land in the CALL's registers (p.x).
                let cargs: Vec<NodeId> = std::iter::once(NONE).chain(p.args.iter().copied()).collect();
                let cnode = self.add(K::Call, 0, f, pc, &cargs, 1, p.s, Val::NIL);
                for (i, x) in v.iter().enumerate() {
                    let n = self.add(K::Res, 0, f, pc, &[cnode, NONE], i as u32, 0, *x);
                    self.wr_reg(f, p.x + i as u32, n);
                }
            }
            _ => {}
        }
    }

    /// A callback frame's return value that is the op's result (an __index function).
    fn result_of_inner(&self, p: &Pend, v: Val) -> Option<NodeId> {
        let fi = *p.inner.last()?;
        let rets = self.frames[fi as usize].rets.as_ref()?;
        let r = *rets.first()?;
        (self.nodes[r as usize].val == v).then_some(r)
    }

    fn post_call(&mut self, f: u32, pc: u32, p: &Pend, v: &[Val]) {
        let a = ia(p.insn);
        let cnode = p.x;
        let callee = self.nodes[p.args[0] as usize].val;
        let cls = self.nodes[cnode as usize].x;
        let name = if cls == 1 { self.name(self.nodes[cnode as usize].s).to_string() } else { String::new() };
        let args: Vec<NodeId> = p.args[1..].to_vec();
        // Where each result came from, when it is a copy.
        let mut src: Vec<NodeId> = vec![NONE; v.len()];
        if cls == 0 {
            // A script function: its frame's RETURN.
            if let Some(&fi) = p.inner.iter().find(|fi| self.frames[**fi as usize].closure == callee.bits as u32 && self.frames[**fi as usize].call == cnode) {
                if let Some(r) = &self.frames[fi as usize].rets {
                    for (i, s) in r.iter().enumerate().take(v.len()) {
                        src[i] = *s;
                    }
                }
            }
        } else {
            match name.as_str() {
                "table.unpack" | "unpack" if !args.is_empty() => {
                    let t = self.nodes[args[0] as usize].val;
                    let i0 = args.get(1).and_then(|n| self.nodes[*n as usize].val.as_num()).unwrap_or(1.0);
                    if t.tt == T_TABLE {
                        for i in 0..v.len() {
                            if let Some(&s) = self.tshadow.get(&(t.bits as u32, Val::num(i0 + i as f64))) {
                                src[i] = s;
                            }
                        }
                    }
                }
                "select" if !args.is_empty() => {
                    if let Some(k) = self.nodes[args[0] as usize].val.as_num() {
                        let k = k as i64;
                        if k >= 1 {
                            for i in 0..v.len() {
                                if let Some(&s) = args.get(k as usize + i) {
                                    src[i] = s;
                                }
                            }
                        }
                    }
                }
                "setmetatable" | "assert" if !args.is_empty() => {
                    for i in 0..v.len().min(args.len()) {
                        src[i] = args[i];
                    }
                }
                "rawget" if args.len() >= 2 => {
                    let t = self.nodes[args[0] as usize].val;
                    let kv = self.nodes[args[1] as usize].val;
                    if t.tt == T_TABLE && !v.is_empty() {
                        let n = self.table_read(f, pc, t, args[1], kv, v[0]);
                        src[0] = n;
                    }
                }
                "rawset" if args.len() >= 3 => {
                    let t = self.nodes[args[0] as usize].val;
                    let kv = self.nodes[args[1] as usize].val;
                    self.table_write(f, pc, t, args[1], kv, args[2]);
                    if !v.is_empty() {
                        src[0] = args[0];
                    }
                }
                "table.insert" if args.len() == 2 => {
                    // t[#t + 1] = v: the slot is the length after it ran (unknown here):
                    // the next read of it validates by value.
                }
                "pcall" | "ypcall" | "xpcall" => {
                    if let Some(&fi) = p.inner.first() {
                        if let Some(r) = &self.frames[fi as usize].rets {
                            for (i, s) in r.iter().enumerate() {
                                if i + 1 < v.len() {
                                    src[i + 1] = *s;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let pack = name == "table.pack";
        for (i, x) in v.iter().enumerate() {
            let s = src[i];
            let s = if s != NONE && self.nodes[s as usize].val == *x { s } else { NONE };
            let n = if pack && i == 0 && x.tt == T_TABLE {
                let tid = x.bits as u32;
                self.tshadow.retain(|(k, _), _| *k != tid);
                let n = self.add(K::TNew, 1, f, pc, &args, tid, 0, *x);
                for (k, an) in args.iter().enumerate() {
                    self.tshadow.insert((tid, Val::num((k + 1) as f64)), *an);
                }
                let nl = self.lit(f, pc, Val::num(args.len() as f64));
                let nk = self.name_id("n");
                let _ = nk;
                if let Some(nid) = self.strs.iter().find(|(_, (b, _))| b.as_slice() == b"n").map(|(k, _)| *k) {
                    self.tshadow.insert((tid, Val { tt: T_STR, bits: nid as u64 }), nl);
                }
                self.snaps.insert(tid, Some(Vec::new()));
                n
            } else {
                self.add(K::Res, 0, f, pc, &[cnode, s], i as u32, 0, *x)
            };
            self.wr_reg(f, a + i as u32, n);
        }
        let _ = callee;
    }
}
