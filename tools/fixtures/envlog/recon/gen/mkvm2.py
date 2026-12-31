#!/usr/bin/env python3
"""mkvm.py + arithmetic/table ops for the envrecon crypto tests (21 sub, 22 mul, 23 mod, 24 idiv,
25 o[r], 26 o[r]=v, 27 #, 28 {}, 29 <). Builds lt-vm.luau: the LT_ test compiled by hand to a tiny register VM, Luraph-shaped:
one line, XOR-encoded constants, every script function a closure of ONE wrapper proto whose body
is the interpreter loop (so every handler, hook replacement and pcall'd function shares a proto),
methods read as values and called with the object as first argument (sig.Connect(sig, fn)),
globals read from getfenv(). Usage: mkvm.py OUT.luau [program.py]"""
import os, sys

K = []          # constant pool
KI = {}
def kidx(v):
    key = (type(v).__name__, v)
    if key not in KI:
        K.append(v); KI[key] = len(K)
    return -KI[key]

NAMES = {}
def reg(name):
    if name not in NAMES:
        NAMES[name] = len(NAMES) + 1
    return NAMES[name]

PROTOS = []
VA = 0  # operand 0 = "..." in calls

class P:
    def __init__(self, params=(), vararg=False):
        self.code = []
        self.params = [reg(p) for p in params]
        self.vararg = vararg
        self.tmpn = 0
        self.idx = len(PROTOS) + 1
        PROTOS.append(self)
    def t(self):
        self.tmpn += 1
        return reg("$t%d_%d" % (self.idx, self.tmpn))
    def e(self, *ins):
        self.code.append(list(ins)); return len(self.code)
    # expressions -> register
    def k(self, v):
        d = self.t(); self.e(1, d, kidx(v)); return d
    def g(self, name):
        d = self.t(); self.e(2, d, kidx(name)); return d
    def ix(self, o, key):
        d = self.t(); self.e(3, d, o, kidx(key)); return d
    def call(self, f, *args, n=1):
        ds = [self.t() for _ in range(n)]
        self.e(5, ds[0] if n else 0, n, f, *args)
        # results land in consecutive registers: allocate them explicitly
        if n > 1:
            self.code[-1] = [19, n, *ds, f, *args]
        return ds[0] if n == 1 else ds
    def m(self, o, name, *args, n=1):
        f = self.ix(o, name)
        return self.call(f, o, *args, n=n)
    def gc(self, gname, *args, n=1):
        return self.call(self.g(gname), *args, n=n)
    def clos(self, child):
        d = self.t(); self.e(6, d, child.idx); return d
    def eq(self, a, b):
        d = self.t(); self.e(9, d, a, b); return d
    def add(self, a, b):
        d = self.t(); self.e(10, d, a, b); return d
    def bin(self, op, a, b):
        d = self.t(); self.e(op, d, a, b); return d
    def sub(self, a, b): return self.bin(21, a, b)
    def mul(self, a, b): return self.bin(22, a, b)
    def mod(self, a, b): return self.bin(23, a, b)
    def idiv(self, a, b): return self.bin(24, a, b)
    def lt(self, a, b): return self.bin(29, a, b)
    def gi(self, o, key):            # o[key] with key in a register
        d = self.t(); self.e(25, d, o, key); return d
    def si(self, o, key, src):       # o[key] = src, key in a register
        self.e(26, o, key, src)
    def ln(self, a):
        d = self.t(); self.e(27, d, a); return d
    def newt(self):
        d = self.t(); self.e(28, d); return d
    def lib(self, lib, name, *args, n=1):   # lib.name(args), read through getfenv
        return self.call(self.ix(self.g(lib), name), *args, n=n)
    def le(self, a, b):
        d = self.t(); self.e(11, d, a, b); return d
    def cat(self, a, b):
        d = self.t(); self.e(16, d, a, b); return d
    # statements
    def local(self, name, src):
        r = reg(name); self.e(14, r, src, 1); return r
    def set(self, name, src):       # assign an existing (maybe outer) variable
        self.e(14, reg(name), src, 0)
    def decl(self, name):
        r = reg(name); self.e(15, r); return r
    def setp(self, o, key, src):
        self.e(4, o, kidx(key), src)
    def pr(self, tag, *args):
        self.call(self.g("print"), self.k(tag), *args, n=0)
    def jmpnot(self, a):
        return self.e(7, a, 0)
    def jmp(self):
        return self.e(8, 0)
    def here(self, at):
        self.code[at - 1][-1] = len(self.code) + 1
    def ret(self, *regs):
        self.e(13, *regs)
    def retcall(self, f, *args):
        self.e(12, f, *args)
    def v(self, name):
        return reg(name)
    def loop(self, var, lo, hi, body):
        i = self.local(var, self.k(lo))
        top = len(self.code) + 1
        c = self.le(i, self.k(hi))
        out = self.jmpnot(c)
        body()
        self.set(var, self.add(i, self.k(1)))
        j = self.jmp(); self.code[j - 1][-1] = top
        self.here(out)


OUT = sys.argv[1]
PROG = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "prog_lt.py")
exec(open(PROG).read())
# ---------------------------------------------------------------- emit
KEY = 0x5A
def enc(s):
    b = s.encode()
    return "{" + ",".join(str(c ^ ((KEY + i) % 256)) for i, c in enumerate(b)) + "}"
def kval(v):
    if isinstance(v, bool): return "true" if v else "false"
    if v is None: return "nil"
    if isinstance(v, (int, float)): return repr(v)
    return "D(" + enc(v) + ")"
def ins(i):
    return "{" + ",".join(str(x) for x in i) + "}"

protos = ",".join("[%d]={p={%s},v=%s,c={%s}}" % (p.idx, ",".join(map(str, p.params)), "true" if p.vararg else "false",
                  ",".join(ins(i) for i in p.code)) for p in PROTOS)
consts = ",".join(kval(v) for v in K)
vm = r"""
local E=getfenv(0) local sel,pk,upk,rs,rg=select,table.pack,table.unpack,rawset,rawget
local function D(t) local o={} for i=1,#t do o[i]=string.char(bit32.bxor(t[i],(KEY+i-1)%256)) end return table.concat(o) end
local K={CONSTS} local PR={PROTOS} local MK
local function lk(f,r) while f do if f.d[r] then return f.v[r] end f=f.up end return nil end
local function st(f,r,x,isl) if isl==1 then f.d[r]=true f.v[r]=x return end local g=f while g do if g.d[r] then g.v[r]=x return end g=g.up end f.d[r]=true f.v[r]=x end
local function kv(f,a) if a<0 then return K[-a] end return lk(f,a) end
MK=function(pi,up) local p=PR[pi] return function(...)
 local F={v={},d={},up=up} local va=pk(...) local c=p.c local pc=1
 for i=1,#p.p do F.d[p.p[i]]=true F.v[p.p[i]]=va[i] end
 if p.v then local n=#p.p va={n=va.n-n,upk(va,n+1,va.n)} end
 while true do local I=c[pc] if not I then return end local o=I[1] pc=pc+1
  if o==1 then st(F,I[2],K[-I[3]],1)
  elseif o==2 then local nm=K[-I[3]] local x if nm=="nil_" then x=nil else x=E[nm] end st(F,I[2],x,1)
  elseif o==3 then st(F,I[2],lk(F,I[3])[K[-I[4]]],1)
  elseif o==4 then lk(F,I[2])[K[-I[3]]]=lk(F,I[4])
  elseif o==5 or o==19 or o==12 then local a,fi,first={},nil,nil
   local n,dst if o==5 then dst=I[2] n=I[3] first=5 elseif o==19 then n=I[2] first=4+n else first=3 end
   local f=lk(F,I[first-1]) local m=0
   for j=first,#I do if I[j]==0 then for q=1,va.n do m=m+1 a[m]=va[q] end else m=m+1 a[m]=kv(F,I[j]) end end
   if o==12 then return f(upk(a,1,m)) end
   local r=pk(f(upk(a,1,m)))
   if o==5 then if n>=1 then st(F,dst,r[1],1) end else for q=1,n do st(F,I[2+q],r[q],1) end end
  elseif o==6 then st(F,I[2],MK(I[3],F),1)
  elseif o==7 then if not lk(F,I[2]) then pc=I[3] end
  elseif o==8 then pc=I[2]
  elseif o==9 then st(F,I[2],lk(F,I[3])==lk(F,I[4]),1)
  elseif o==10 then st(F,I[2],lk(F,I[3])+lk(F,I[4]),1)
  elseif o==11 then st(F,I[2],lk(F,I[3])<=lk(F,I[4]),1)
  elseif o==13 then local r={} for j=2,#I do r[j-1]=lk(F,I[j]) end return upk(r,1,#I-1)
  elseif o==14 then st(F,I[2],lk(F,I[3]),I[4])
  elseif o==15 then st(F,I[2],nil,1)
  elseif o==16 then st(F,I[2],lk(F,I[3])..lk(F,I[4]),1)
  elseif o==20 then st(F,I[2],lk(F,I[3]):GetFullName(),1)
  elseif o==21 then st(F,I[2],kv(F,I[3])-kv(F,I[4]),1)
  elseif o==22 then st(F,I[2],kv(F,I[3])*kv(F,I[4]),1)
  elseif o==23 then st(F,I[2],kv(F,I[3])%kv(F,I[4]),1)
  elseif o==24 then st(F,I[2],kv(F,I[3])//kv(F,I[4]),1)
  elseif o==25 then st(F,I[2],lk(F,I[3])[kv(F,I[4])],1)
  elseif o==26 then lk(F,I[2])[kv(F,I[3])]=kv(F,I[4])
  elseif o==27 then st(F,I[2],#lk(F,I[3]),1)
  elseif o==28 then st(F,I[2],{},1)
  elseif o==29 then st(F,I[2],kv(F,I[3])<kv(F,I[4]),1)
  elseif o==17 then st(F,I[2],{[K[-I[3]]]=K[-I[4]]},1)
  end
 end end end
return MK(1,nil)(...)
"""
src = vm.replace("KEY", str(KEY)).replace("{CONSTS}", "{" + consts + "}").replace("{PROTOS}", "{" + protos + "}")
# one line
src = " ".join(line.strip() for line in src.strip().splitlines())
open(OUT, "w").write(src + "\n")
print("protos", len(PROTOS), "consts", len(K), "bytes", len(src))
