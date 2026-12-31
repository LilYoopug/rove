#!/usr/bin/env python3
"""Bytecode-VM obfuscation samples for the env logger corpus, made from our own corpus scripts.

Two shapes of the public "Lua 5.1 bytecode VM" obfuscators, written from scratch here
(no third-party obfuscator code is used or needed):

  ib2   IronBrew2-shaped: luac 5.1 bytecode re-serialised into one XOR-encoded string,
        a deserializer, and ONE `Wrap(Chunk, Upvalues, Env)` whose inner `function(...)` is
        every script function (all closures share that proto). Opcodes are shuffled and
        dispatched by an `if Enum <= k` tree; RK operands become specialised opcodes with
        the constant inline. Upvalues are a setmetatable proxy per closure whose
        __index/__newindex point into the creating frame's stack (closed by CLOSE).

  ms    MoonSec-shaped: the same VM idea with string constants kept encrypted and decrypted
        by a function on every use (string.byte/char + table.concat), upvalues boxed in
        plain tables ({v}), globals through a proxy env (setmetatable({}, {__index=env,
        __newindex=env})), and each closure body run under pcall and its error raised again
        with the location replaced ("Sec:<pc>: msg"), error objects passed through.

usage: vm51.py ib2|ms in.lua out.lua [seed]   (in.lua: Lua 5.1 source, see to51.py)
"""
import random, struct, subprocess, sys, tempfile, os

OPS = ("MOVE LOADK LOADBOOL LOADNIL GETUPVAL GETGLOBAL GETTABLE SETGLOBAL SETUPVAL SETTABLE "
       "NEWTABLE SELF ADD SUB MUL DIV MOD POW UNM NOT LEN CONCAT JMP EQ LT LE TEST TESTSET CALL "
       "TAILCALL RETURN FORLOOP FORPREP TFORLOOP SETLIST CLOSE CLOSURE VARARG").split()


# ---------------------------------------------------------------- luac 5.1 reader
class R:
    def __init__(self, b):
        self.b, self.p = b, 0
    def u8(self):
        v = self.b[self.p]; self.p += 1; return v
    def i32(self):
        v = struct.unpack_from("<i", self.b, self.p)[0]; self.p += 4; return v
    def u32(self):
        v = struct.unpack_from("<I", self.b, self.p)[0]; self.p += 4; return v
    def sz(self):
        v = struct.unpack_from("<Q", self.b, self.p)[0]; self.p += 8; return v
    def f64(self):
        v = struct.unpack_from("<d", self.b, self.p)[0]; self.p += 8; return v
    def s(self):
        n = self.sz()
        if n == 0:
            return None
        v = self.b[self.p:self.p + n - 1]; self.p += n; return v


def read_fn(r):
    f = {}
    r.s(); r.i32(); r.i32()
    f["nups"], f["nparams"], f["vararg"], _ = r.u8(), r.u8(), r.u8(), r.u8()
    f["code"] = [r.u32() for _ in range(r.i32())]
    ks = []
    for _ in range(r.i32()):
        t = r.u8()
        if t == 0: ks.append(None)
        elif t == 1: ks.append(bool(r.u8()))
        elif t == 3: ks.append(r.f64())
        elif t == 4: ks.append(r.s())
        else: raise ValueError("const type %d" % t)
    f["k"] = ks
    f["protos"] = [read_fn(r) for _ in range(r.i32())]
    f["lines"] = [r.i32() for _ in range(r.i32())]
    for _ in range(r.i32()):
        r.s(); r.i32(); r.i32()
    for _ in range(r.i32()):
        r.s()
    return f


def luac(path):
    with tempfile.TemporaryDirectory() as d:
        out = os.path.join(d, "o.luac")
        subprocess.run(["luac5.1", "-o", out, path], check=True)
        b = open(out, "rb").read()
    assert b[:4] == b"\x1bLua" and b[4] == 0x51 and b[6:12] == bytes([1, 4, 8, 4, 8, 0]), "unexpected luac header"
    return read_fn(R(b[12:]))


# ---------------------------------------------------------------- lowering
# Each lowered instruction: (variant, [operands]) where variant names the handler and the
# kind of its RK operands: r = register, k = inline constant, e = encrypted string (ms).
def lower(f, mode, strings):
    out = []
    code, ks = f["code"], f["k"]
    i = 0
    skip_setlist = set()
    while i < len(code):
        ins = code[i]
        op = OPS[ins & 0x3F]; a = (ins >> 6) & 0xFF; c = (ins >> 14) & 0x1FF; b = (ins >> 23) & 0x1FF
        bx = (ins >> 14) & 0x3FFFF; sbx = bx - 131071

        def rk(x):
            if x >= 256:
                v = ks[x - 256]
                if mode == "ms" and isinstance(v, bytes):
                    return "e", strings.setdefault(v, len(strings) + 1)
                return "k", v
            return "r", x

        def kconst(x):
            v = ks[x]
            if mode == "ms" and isinstance(v, bytes):
                return "e", strings.setdefault(v, len(strings) + 1)
            return "k", v
        if i in skip_setlist:
            out.append(("NOP", [])); i += 1; continue
        if op in ("MOVE", "UNM", "NOT", "LEN", "GETUPVAL", "SETUPVAL"):
            out.append((op, [a, b]))
        elif op == "LOADK":
            kk, v = kconst(bx); out.append((op + kk, [a, v]))
        elif op in ("GETGLOBAL", "SETGLOBAL"):
            kk, v = kconst(bx); out.append((op + kk, [a, v]))
        elif op == "LOADBOOL":
            out.append((op, [a, b != 0, c != 0]))
        elif op == "LOADNIL":
            out.append((op, [a, b]))
        elif op in ("GETTABLE", "SELF"):
            kk, v = rk(c); out.append((op + kk, [a, b, v]))
        elif op in ("SETTABLE", "ADD", "SUB", "MUL", "DIV", "MOD", "POW"):
            kb, vb = rk(b); kc, vc = rk(c); out.append((op + kb + kc, [a, vb, vc]))
        elif op in ("EQ", "LT", "LE"):
            kb, vb = rk(b); kc, vc = rk(c); out.append((op + kb + kc, [a != 0, vb, vc]))
        elif op == "NEWTABLE":
            out.append((op, [a]))
        elif op == "CONCAT":
            out.append((op, [a, b, c]))
        elif op == "JMP":
            out.append((op, [i + 1 + sbx]))           # 0-based target; +1 below for Lua
        elif op in ("FORLOOP", "FORPREP"):
            out.append((op, [a, i + 1 + sbx]))
        elif op == "TEST":
            out.append((op, [a, c != 0]))
        elif op == "TESTSET":
            out.append((op, [a, b, c != 0]))
        elif op in ("CALL", "TAILCALL"):
            out.append((op, [a, b, c]))
        elif op == "RETURN":
            out.append((op, [a, b]))
        elif op == "TFORLOOP":
            out.append((op, [a, c]))
        elif op == "SETLIST":
            if c == 0:
                c = code[i + 1]; skip_setlist.add(i + 1)
            out.append((op, [a, b, c]))
        elif op == "CLOSE":
            out.append((op, [a]))
        elif op == "CLOSURE":
            p = f["protos"][bx]
            ups = []
            for j in range(p["nups"]):
                u = code[i + 1 + j]; uop = OPS[u & 0x3F]; ub = (u >> 23) & 0x1FF
                ups.append([1 if uop == "MOVE" else 0, ub])
            out.append((op, [a, bx + 1, ups]))
        elif op == "VARARG":
            out.append((op, [a, b]))
        else:
            raise ValueError(op)
        i += 1
    # jump targets: 0-based instruction index -> the VIP value before the loop's `VIP = VIP + 1`
    fixed = []
    for v, ops in out:
        if v == "JMP":
            ops = [ops[0]]                      # VIP (1-based) of the target = idx+1; set VIP = idx
        elif v in ("FORLOOP", "FORPREP"):
            ops = [ops[0], ops[1]]
        fixed.append((v, ops))
    return fixed, [lower(p, mode, strings) for p in f["protos"]], f


# ---------------------------------------------------------------- handlers (Lua)
def handlers(mode):
    def RK(kind, slot):
        if kind == "r": return "Stk[Inst[%d]]" % slot
        if kind == "k": return "Inst[%d]" % slot
        return "D(Inst[%d])" % slot
    H = {}
    H["NOP"] = ""
    H["MOVE"] = "Stk[Inst[2]] = Stk[Inst[3]]"
    for kk in "ke":
        H["LOADK" + kk] = "Stk[Inst[2]] = %s" % RK(kk, 3)
        H["GETGLOBAL" + kk] = "Stk[Inst[2]] = Env[%s]" % RK(kk, 3)
        H["SETGLOBAL" + kk] = "Env[%s] = Stk[Inst[2]]" % RK(kk, 3)
    H["LOADBOOL"] = "Stk[Inst[2]] = Inst[3]; if Inst[4] then VIP = VIP + 1 end"
    H["LOADNIL"] = "for Idx = Inst[2], Inst[3] do Stk[Idx] = nil end"
    if mode == "ib2":
        H["GETUPVAL"] = "Stk[Inst[2]] = Upvalues[Inst[3]]"
        H["SETUPVAL"] = "Upvalues[Inst[3]] = Stk[Inst[2]]"
    else:
        H["GETUPVAL"] = "local Box = Upvalues[Inst[3]]; Stk[Inst[2]] = Box[1][Box[2]]"
        H["SETUPVAL"] = "local Box = Upvalues[Inst[3]]; Box[1][Box[2]] = Stk[Inst[2]]"
    for kk in "rke":
        H["GETTABLE" + kk] = "Stk[Inst[2]] = Stk[Inst[3]][%s]" % RK(kk, 4)
        H["SELF" + kk] = "local A = Inst[2]; local B = Stk[Inst[3]]; Stk[A + 1] = B; Stk[A] = B[%s]" % RK(kk, 4)
        for kc in "rke":
            H["SETTABLE" + kk + kc] = "Stk[Inst[2]][%s] = %s" % (RK(kk, 3), RK(kc, 4))
            for op, sym in (("ADD", "+"), ("SUB", "-"), ("MUL", "*"), ("DIV", "/"), ("MOD", "%"), ("POW", "^")):
                H[op + kk + kc] = "Stk[Inst[2]] = %s %s %s" % (RK(kk, 3), sym, RK(kc, 4))
            for op, sym in (("EQ", "=="), ("LT", "<"), ("LE", "<=")):
                H[op + kk + kc] = "if (%s %s %s) ~= Inst[2] then VIP = VIP + 1 end" % (RK(kk, 3), sym, RK(kc, 4))
    H["UNM"] = "Stk[Inst[2]] = -Stk[Inst[3]]"
    H["NOT"] = "Stk[Inst[2]] = not Stk[Inst[3]]"
    H["LEN"] = "Stk[Inst[2]] = #Stk[Inst[3]]"
    H["NEWTABLE"] = "Stk[Inst[2]] = {}"
    H["CONCAT"] = "local B = Inst[3]; local S = Stk[B]; for Idx = B + 1, Inst[4] do S = S .. Stk[Idx] end; Stk[Inst[2]] = S"
    H["JMP"] = "VIP = Inst[2]"
    H["TEST"] = "if (not Stk[Inst[2]]) == Inst[3] then VIP = VIP + 1 end"
    H["TESTSET"] = "local V = Stk[Inst[3]]; if (not V) ~= Inst[4] then Stk[Inst[2]] = V else VIP = VIP + 1 end"
    H["CALL"] = """local A = Inst[2]; local B = Inst[3]; local C = Inst[4]; local F = Stk[A]
local Lim; if B == 0 then Lim = Top else Lim = A + B - 1 end
if C == 1 then F(Unpack(Stk, A + 1, Lim))
elseif C == 2 then Stk[A] = F(Unpack(Stk, A + 1, Lim))
else local Res = Pack(F(Unpack(Stk, A + 1, Lim))); local N = Res.n
if C == 0 then Top = A + N - 1 else N = C - 1 end
for Idx = 1, N do Stk[A + Idx - 1] = Res[Idx] end end"""
    H["TAILCALL"] = """local A = Inst[2]; local B = Inst[3]; local Lim; if B == 0 then Lim = Top else Lim = A + B - 1 end
do return Stk[A](Unpack(Stk, A + 1, Lim)) end"""
    H["RETURN"] = """local A = Inst[2]; local B = Inst[3]
if B == 1 then do return end elseif B == 0 then do return Unpack(Stk, A, Top) end else do return Unpack(Stk, A, A + B - 2) end end"""
    H["FORPREP"] = "local A = Inst[2]; Stk[A] = Stk[A] - Stk[A + 2]; VIP = Inst[3]"
    H["FORLOOP"] = """local A = Inst[2]; local Step = Stk[A + 2]; local Idx = Stk[A] + Step; Stk[A] = Idx
if (Step > 0 and Idx <= Stk[A + 1]) or (Step <= 0 and Idx >= Stk[A + 1]) then VIP = Inst[3]; Stk[A + 3] = Idx end"""
    H["TFORLOOP"] = """local A = Inst[2]; local C = Inst[3]; local Res = Pack(Stk[A](Stk[A + 1], Stk[A + 2]))
for Idx = 1, C do Stk[A + 2 + Idx] = Res[Idx] end
if Stk[A + 3] ~= nil then Stk[A + 2] = Stk[A + 3] else VIP = VIP + 1 end"""
    H["SETLIST"] = """local A = Inst[2]; local B = Inst[3]; local T = Stk[A]; local Base = (Inst[4] - 1) * 50
if B == 0 then B = Top - A end
for Idx = 1, B do T[Base + Idx] = Stk[A + Idx] end"""
    H["VARARG"] = """local A = Inst[2]; local B = Inst[3]
if B == 0 then for Idx = 0, Varargsz - 1 do Stk[A + Idx] = Vararg[Idx] end; Top = A + Varargsz - 1
else for Idx = 0, B - 2 do Stk[A + Idx] = Vararg[Idx] end end"""
    if mode == "ib2":
        H["CLOSE"] = """local A = Inst[2]
for Cell, Reg in Next, Open do if Reg >= A then Cell[1] = {[Reg] = Stk[Reg]}; Open[Cell] = nil; Cells[Reg] = nil end end"""
        H["CLOSURE"] = """local NewProto = Proto[Inst[3]]; local Ups = Inst[4]; local Indexes = {}
local NewUvals = Setmetatable({}, {__index = function(_, Key) local Val = Indexes[Key]; return Val[1][Val[2]] end,
  __newindex = function(_, Key, Value) local Val = Indexes[Key]; Val[1][Val[2]] = Value end})
for Idx = 1, #Ups do local U = Ups[Idx]
  if U[1] == 1 then local Cell = Cells[U[2]]; if not Cell then Cell = {Stk, U[2]}; Cells[U[2]] = Cell; Open[Cell] = U[2] end; Indexes[Idx - 1] = Cell
  else Indexes[Idx - 1] = {Upvalues, U[2]} end end
VIP = VIP + #Ups
Stk[Inst[2]] = Wrap(NewProto, NewUvals, Env)"""
    else:
        H["CLOSE"] = """local A = Inst[2]
for Reg, Box in Next, Cells do if Reg >= A then Box[1] = {[Reg] = Stk[Reg]}; Cells[Reg] = nil end end"""
        H["CLOSURE"] = """local NewProto = Proto[Inst[3]]; local Ups = Inst[4]; local NewUvals = {}
for Idx = 1, #Ups do local U = Ups[Idx]
  if U[1] == 1 then local Box = Cells[U[2]]; if not Box then Box = {Stk, U[2]}; Cells[U[2]] = Box end; NewUvals[Idx - 1] = Box
  else NewUvals[Idx - 1] = Upvalues[U[2]] end end
VIP = VIP + #Ups
Stk[Inst[2]] = Wrap(NewProto, NewUvals, Env)"""
    return H


# ---------------------------------------------------------------- serialisation
def varint(n, out):
    while True:
        b = n & 0x7F; n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b); return


def value(v, out):
    if v is None: out.append(0)
    elif v is False: out.append(1)
    elif v is True: out.append(2)
    elif isinstance(v, (bytes, str)):
        b = v if isinstance(v, bytes) else v.encode()
        out.append(5); varint(len(b), out); out.extend(b)
    elif isinstance(v, list):
        out.append(6); varint(len(v), out)
        for x in v: value(x, out)
    else:
        f = float(v)
        if f != f: out.append(9)
        elif f == float("inf"): out.append(7)
        elif f == float("-inf"): out.append(8)
        elif f == int(f) and abs(f) < 2 ** 52 and not (f == 0 and str(f).startswith("-")):
            n = int(f); out.append(3); varint((n << 1) if n >= 0 else ((-n << 1) - 1), out)
        else:
            s = repr(f).encode(); out.append(4); varint(len(s), out); out.extend(s)


def ser_proto(lp, raw, enum, out):
    ins, protos = lp[0], lp[1]
    out.append(raw["nparams"]); out.append(1 if raw["vararg"] else 0)
    varint(len(ins), out)
    for v, ops in ins:
        varint(enum[v], out); varint(len(ops), out)
        for x in ops:
            value(x, out)
    varint(len(protos), out)
    for p, rp in zip(protos, raw["protos"]):
        ser_proto(p, rp, enum, out)


def lua_bytes(b):
    return "".join("\\%d" % x for x in b)


def collect(lp, s):
    for v, _ in lp[0]:
        s.add(v)
    for p in lp[1]:
        collect(p, s)


def tree(enums, H, ind):
    """IronBrew-style dispatch: `if Enum <= mid then ... else ... end`."""
    if len(enums) == 1:
        e, name = enums[0]
        return "\n".join(ind + l for l in (H[name] or "do end").split("\n"))
    mid = len(enums) // 2
    left, right = enums[:mid], enums[mid:]
    return "%sif Enum <= %d then\n%s\n%selse\n%s\n%send" % (ind, left[-1][0], tree(left, H, ind + " "), ind, tree(right, H, ind + " "), ind)


def build(mode, src_path, seed):
    rnd = random.Random(seed)
    raw = luac(src_path)
    strings = {}
    lp_full = lower(raw, mode, strings)
    lp = (lp_full[0], lp_full[1])

    def strip(t):
        return (t[0], [strip(p) for p in t[1]])
    lp = strip(lp_full)
    used = set(); collect(lp, used)
    H = handlers(mode)
    names = sorted(used)
    nums = rnd.sample(range(0, len(names) * 3), len(names))
    enum = dict(zip(names, nums))
    order = sorted((n, v) for v, n in enum.items())
    body = bytearray()
    ser_proto(lp, raw, enum, body)
    key = rnd.randrange(1, 255)
    enc = bytes((b ^ ((key + i * 7) & 0xFF)) for i, b in enumerate(body))
    dispatch = tree(order, H, "   ")
    pre = []
    pre.append("local Byte, Char, Sub, Concat, Select, Setmetatable, Next, ToNumber = string.byte, string.char, string.sub, table.concat, select, setmetatable, next, tonumber")
    pre.append("local Unpack = unpack or table.unpack")
    pre.append("local function Pack(...) return {n = Select('#', ...), ...} end")
    pre.append("local function BXor(A, B) local R, P = 0, 1 while A > 0 or B > 0 do local X, Y = A % 2, B % 2 if X ~= Y then R = R + P end A, B, P = (A - X) / 2, (B - Y) / 2, P * 2 end return R end")
    pre.append('local ByteString = "%s"' % lua_bytes(enc))
    pre.append("local Pos, Key = 1, %d" % key)
    pre.append("local function gBits8() local V = BXor(Byte(ByteString, Pos, Pos), (Key + (Pos - 1) * 7) % 256); Pos = Pos + 1; return V end")
    pre.append("local function gVar() local N, S = 0, 1 while true do local B = gBits8(); N = N + (B % 128) * S; S = S * 128 if B < 128 then return N end end end")
    pre.append("local function gStr(N) local T = {} for I = 1, N do T[I] = Char(gBits8()) end return Concat(T) end")
    pre.append("""local function gVal()
 local T = gBits8()
 if T == 0 then return nil elseif T == 1 then return false elseif T == 2 then return true
 elseif T == 3 then local Z = gVar(); if Z % 2 == 0 then return Z / 2 else return -(Z + 1) / 2 end
 elseif T == 4 then return ToNumber(gStr(gVar())) elseif T == 5 then return gStr(gVar())
 elseif T == 6 then local L = {} for I = 1, gVar() do L[I] = gVal() end return L
 elseif T == 7 then return 1 / 0 elseif T == 8 then return -1 / 0 else return 0 / 0 end
end""")
    pre.append("""local function Deserialize()
 local Params, IsVararg = gBits8(), gBits8()
 local Instr = {}
 for I = 1, gVar() do local Inst = {gVar()} for J = 1, gVar() do Inst[J + 1] = gVal() end Instr[I] = Inst end
 local Proto = {}
 for I = 1, gVar() do Proto[I] = Deserialize() end
 return {Instr, Proto, Params, IsVararg}
end""")
    if mode == "ms":
        sk = rnd.randrange(1, 255)
        table = []
        for s, idx in sorted(strings.items(), key=lambda kv: kv[1]):
            table.append('"%s"' % lua_bytes(bytes((c ^ ((sk + j * 13) & 0xFF)) for j, c in enumerate(s))))
        pre.append("local EncK = {%s}" % ", ".join(table))
        pre.append("local function D(I) local E = EncK[I]; local T = {} for J = 1, #E do T[J] = Char(BXor(Byte(E, J), (%d + (J - 1) * 13) %% 256)) end return Concat(T) end" % sk)
    head = "local Wrap\nWrap = function(Chunk, Upvalues, Env)\n local Instr, Proto, Params, IsVararg = Chunk[1], Chunk[2], Chunk[3], Chunk[4]\n"
    loop = """  local VIP, Top = 1, -1
  local Vararg, Args, PCount = {}, Pack(...), Select('#', ...) - 1
  local Stk, Cells, Open = {}, {}, {}
  for Idx = 0, PCount do if Idx >= Params then Vararg[Idx - Params] = Args[Idx + 1] else Stk[Idx] = Args[Idx + 1] end end
  local Varargsz = PCount - Params + 1
  local Inst, Enum
  while true do
   Inst = Instr[VIP]; Enum = Inst[1]
%s
   VIP = VIP + 1
  end
""" % dispatch
    if mode == "ib2":
        fn = head + " return function(...)\n" + loop + " end\nend"
        tail = "return Wrap(Deserialize(), {}, getfenv(0))(...)"
    else:
        fn = (head + " local function Run(...)\n" + loop + " end\n"
              " return function(...)\n"
              "  local Res = Pack(pcall(Run, ...))\n"
              "  if Res[1] then return Unpack(Res, 2, Res.n) end\n"
              "  local Err = Res[2]\n"
              "  if type(Err) == 'string' then Err = 'Sec:' .. (Err:match('^[^:]+:%d+: (.*)$') or Err) end\n"
              "  error(Err, 0)\n"
              " end\nend")
        tail = "local RealEnv = getfenv(0)\nreturn Wrap(Deserialize(), {}, Setmetatable({}, {__index = RealEnv, __newindex = RealEnv}))(...)"
    banner = {"ib2": "-- vm51 ib2-shaped sample (Rove env logger corpus, generated from a corpus script)",
              "ms": "-- vm51 ms-shaped sample (Rove env logger corpus, generated from a corpus script)"}[mode]
    return banner + "\n" + "\n".join(pre) + "\n" + fn + "\n" + tail + "\n"


if __name__ == "__main__":
    mode, src, dst = sys.argv[1], sys.argv[2], sys.argv[3]
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else 1
    out = build(mode, src, seed)
    open(dst, "w").write(out)
    r = subprocess.run(["luac5.1", "-p", dst], capture_output=True, text=True)
    if r.returncode:
        sys.exit("generated code does not parse: " + r.stderr)
