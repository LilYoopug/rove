// Rove env logger, reconstruction trace (envrecon): every op of the script's
// own code, with the values it read and wrote, so the Rust side
// (rust-client rust_host/envlog/recon) can rebuild what the script computed
// as expressions linked by the op that produced each value (not by equal
// numbers), and emit a runnable reconstruction of an algorithm it ran.
//
// Included by vm_envlog.cpp. The interpreter's single-step dispatch calls
// rove_envlog_recon_op before every op of a thread in the run's set running
// the script's code while rove_envrecon_on is set (lvmexecute.cpp). Like the
// rest of the logger the hook only copies: no Lua allocation, no metamethod,
// no error, no yield, no register / top / savedpc written. Values are written
// raw; strings are interned by address (freed ones are forgotten through
// rove_envlog_freeobj), tables snapshotted once when first used as a table.
//
// Stream: u64 words. A record is a header word (kind in the low byte, a count
// in the next byte) then its words; a value is two words (tt | sub << 8 |
// extra << 32, bits). Kinds (mirrored in rust_host/envlog/recon/stream.rs):
//   ENTER  w0: 1 | nv<<8 | pc<<32; w1: serial | parent<<32; w2: closure;
//          w3: proto id | tid<<32; w4: base address; w5: depth | nargs<<32; nv values (the arguments)
//   OP     w0: 2 | nv<<8 | op<<16 | pc<<32; w1: serial | extra<<32 (FASTCALL*: the CALL's A); w2: insn | aux<<32; nv values (what it reads)
//   POST   w0: 3 | nv<<8 | pc<<32; w1: serial; nv values (what the op at pc wrote)
//   STR    w0: 4 | id<<32; w1: len | stored<<32; ceil(stored/8) words
//   FN     w0: 5 | isC<<8 | proto id<<32; w1: closure; w2: C function
//   SNAP   w0: 6 | n<<32; w1: table; w2: metatable; n key/value pairs (4 words each)
//   FREE   w0: 7 | isstr<<8 | id<<32; w1: address
//   PROTO  (at the drain) w0: 8 | id<<32; w1: linedefined | numparams<<32 | vararg<<40 | nups<<48;
//          w2: sizecode | nlocvars<<32; w3: name str id | source str id<<32;
//          ceil(sizecode/2) words of lines (u32 each); nlocvars words (name id | reg<<32 | ...) + 1 word (startpc | endpc<<32) each;
//          nups words (name str id)
//   MOVEUV w0: 9; w1: old address; w2: new address (an upvalue closed)
//   CUT    w0: 10 | why<<8 (a budget ran out: nothing after it)
//   UNWIND w0: 11; w1: serial (a frame left without its RETURN: an error)
//   REBASE w0: 12; w1: serial; w2: new base address (PREPVARARGS moved the frame)
//   RESTACK w0: 13; w1: old stack; w2: new stack; w3: size in bytes (a thread's stack moved)

extern "C" bool rove_envrecon_on = false; // some run records (lvmexecute.cpp checks it)
static int rove_envrecon_runs = 0;

enum
{
    RK_ENTER = 1,
    RK_OP = 2,
    RK_POST = 3,
    RK_STR = 4,
    RK_FN = 5,
    RK_SNAP = 6,
    RK_FREE = 7,
    RK_PROTO = 8,
    RK_MOVEUV = 9,
    RK_CUT = 10,
    RK_UNWIND = 11,
    RK_REBASE = 12,
    RK_RESTACK = 13,
};

enum
{
    RP_NONE = 0,
    RP_REGS = 1,   // POST of registers [ra, ra + n) (n < 0: to L->top)
    RP_FAST = 2,   // a fast call: POST unless the next op is its fallback
    RP_REBASE = 3, // PREPVARARGS ran: the next op has the new base
};

struct ReconFrame
{
    int depth;
    Closure* cl;
    StkId base; // to tell a new frame at the same depth (compared by offset)
    ptrdiff_t boff;
    uint32_t serial;
    uint32_t pend_pc;
    int pend_ra;
    int pend_n;
    uint8_t pend;
    uint32_t fast_call; // RP_FAST: the CALL's pc
};

struct ReconThread
{
    uint32_t tid;
    TValue* stack;
    int stacksize;
    std::vector<ReconFrame> fr;
};

struct RoveRecon
{
    bool on = false;
    bool cut = false;
    uint64_t ops = 0;
    uint64_t max_ops = 0;
    size_t max_words = 0;
    uint64_t max_snap = 0;
    uint64_t snap_used = 0;
    size_t max_str = 0;
    size_t str_used = 0;
    uint32_t next_serial = 1;
    uint32_t next_tid = 1;
    uint32_t next_str = 1;
    std::vector<uint64_t> w;
    std::vector<uint64_t> sc;  // values of the record being built
    std::vector<uint64_t> ssc; // values of a snapshot being built
    std::unordered_map<lua_State*, ReconThread> th;
    lua_State* lastL = nullptr;
    ReconThread* lastT = nullptr;
    std::unordered_map<const TString*, uint32_t> strs;
    std::unordered_map<const Proto*, uint32_t> protos;
    std::vector<Proto*> plist;
    std::unordered_set<const void*> objs;    // functions described, tables / buffers given out
    std::unordered_set<const void*> snapped; // tables snapshotted (or made in the trace)
};

static void recon_stop(RoveRecon* R, int why)
{
    if (!R->on)
        return;
    R->on = false;
    R->cut = why != 0;
    if (why)
        R->w.push_back(RK_CUT | (uint64_t(why) << 8));
    R->strs.clear();
    R->objs.clear();
    R->snapped.clear();
    R->th.clear();
    R->lastL = nullptr;
    R->lastT = nullptr;
    if (--rove_envrecon_runs <= 0)
    {
        rove_envrecon_runs = 0;
        rove_envrecon_on = false;
    }
}

static uint32_t recon_str(RoveRecon* R, TString* ts)
{
    auto it = R->strs.find(ts);
    if (it != R->strs.end())
        return it->second;
    uint32_t id = R->next_str++;
    R->strs.emplace(ts, id);
    size_t len = ts->len;
    size_t stored = len <= 65536 && R->str_used + len <= R->max_str ? len : 0;
    R->str_used += stored;
    R->w.push_back(RK_STR | (uint64_t(id) << 32));
    R->w.push_back(uint64_t(len) | (uint64_t(stored) << 32));
    size_t nw = (stored + 7) / 8;
    size_t at = R->w.size();
    R->w.resize(at + nw, 0);
    if (stored)
        memcpy(&R->w[at], getstr(ts), stored);
    return id;
}

static uint32_t recon_proto(RoveRecon* R, Proto* p)
{
    auto it = R->protos.find(p);
    if (it != R->protos.end())
        return it->second;
    uint32_t id = uint32_t(R->plist.size() + 1);
    R->protos.emplace(p, id);
    R->plist.push_back(p);
    return id;
}

static_assert(sizeof(TValue) == 16, "the Rust side addresses registers as base + 16 * r");

// Value tags of the stream (stable, whatever the VM's type order).
enum
{
    RV_NIL = 0,
    RV_BOOL = 1,
    RV_LIGHT = 2,
    RV_NUM = 3,
    RV_STR = 4,
    RV_TABLE = 5,
    RV_FN = 6,
    RV_UDATA = 7,
    RV_THREAD = 8,
    RV_BUF = 9,
    RV_VECTOR = 10,
    RV_OTHER = 11,
    RV_LOC = 0xFE,
};

static inline uint64_t recon_tag(int tt)
{
    switch (tt)
    {
    case LUA_TNIL:
        return RV_NIL;
    case LUA_TBOOLEAN:
        return RV_BOOL;
    case LUA_TLIGHTUSERDATA:
        return RV_LIGHT;
    case LUA_TNUMBER:
        return RV_NUM;
    case LUA_TSTRING:
        return RV_STR;
    case LUA_TTABLE:
        return RV_TABLE;
    case LUA_TFUNCTION:
        return RV_FN;
    case LUA_TUSERDATA:
        return RV_UDATA;
    case LUA_TTHREAD:
        return RV_THREAD;
    case LUA_TBUFFER:
        return RV_BUF;
    case LUA_TVECTOR:
        return RV_VECTOR;
    default:
        return RV_OTHER;
    }
}

static void recon_val(RoveRecon* R, std::vector<uint64_t>& out, const TValue* o)
{
    uint64_t a = recon_tag(o->tt);
    uint64_t b = 0;
    switch (o->tt)
    {
    case LUA_TNIL:
        break;
    case LUA_TBOOLEAN:
        b = bvalue(o) ? 1 : 0;
        break;
    case LUA_TNUMBER:
    {
        double d = nvalue(o);
        memcpy(&b, &d, 8);
        break;
    }
    case LUA_TSTRING:
        b = recon_str(R, tsvalue(o));
        break;
    case LUA_TLIGHTUSERDATA:
        b = uint64_t(uintptr_t(pvalue(o)));
        break;
    case LUA_TFUNCTION:
    {
        Closure* c = clvalue(o);
        b = uint64_t(uintptr_t(c));
        if (R->objs.insert(c).second)
        {
            R->w.push_back(RK_FN | (uint64_t(c->isC) << 8) | (c->isC ? 0 : uint64_t(recon_proto(R, c->l.p)) << 32));
            R->w.push_back(b);
            R->w.push_back(c->isC ? uint64_t(uintptr_t(c->c.f)) : 0);
        }
        break;
    }
    case LUA_TTABLE:
    case LUA_TUSERDATA:
    case LUA_TTHREAD:
    case LUA_TBUFFER:
        b = uint64_t(uintptr_t(gcvalue(o)));
        R->objs.insert(gcvalue(o));
        if (o->tt == LUA_TBUFFER)
            a |= uint64_t(bufvalue(o)->len) << 32;
        break;
    default:
        if (iscollectable(o))
            b = uint64_t(uintptr_t(gcvalue(o)));
        break;
    }
    out.push_back(a);
    out.push_back(b);
}

static inline void recon_val_num(std::vector<uint64_t>& out, double d)
{
    uint64_t b;
    memcpy(&b, &d, 8);
    out.push_back(RV_NUM);
    out.push_back(b);
}

// The contents of a table the trace has not seen yet (once): what a read
// finds there when nothing in the trace wrote it.
static void recon_snap(RoveRecon* R, const TValue* t)
{
    if (!ttistable(t))
        return;
    LuaTable* h = hvalue(t);
    if (!R->snapped.insert(h).second)
        return;
    R->objs.insert(h);
    int sa = h->sizearray;
    int sn = h->node != &luaH_dummynode ? sizenode(h) : 0;
    if (R->snap_used + uint64_t(sa + sn) > R->max_snap || sa + sn > 65536)
    {
        R->w.push_back(RK_SNAP | (uint64_t(UINT32_MAX) << 32));
        R->w.push_back(uint64_t(uintptr_t(h)));
        R->w.push_back(0);
        return;
    }
    R->ssc.clear();
    uint32_t n = 0;
    for (int i = 0; i < sa; i++)
    {
        const TValue* v = &h->array[i];
        if (ttisnil(v))
            continue;
        recon_val_num(R->ssc, double(i + 1));
        recon_val(R, R->ssc, v);
        n++;
    }
    for (int i = 0; i < sn; i++)
    {
        LuaNode* nd = gnode(h, i);
        if (ttisnil(gval(nd)) || nd->key.tt == LUA_TDEADKEY)
            continue;
        TValue key;
        key.value = nd->key.value;
        memcpy(key.extra, nd->key.extra, sizeof(key.extra));
        key.tt = nd->key.tt;
        recon_val(R, R->ssc, &key);
        recon_val(R, R->ssc, gval(nd));
        n++;
    }
    R->snap_used += n;
    R->w.push_back(RK_SNAP | (uint64_t(n) << 32));
    R->w.push_back(uint64_t(uintptr_t(h)));
    R->w.push_back(uint64_t(uintptr_t(h->metatable)));
    R->w.insert(R->w.end(), R->ssc.begin(), R->ssc.end());
}

static ReconThread* recon_thread(RoveRecon* R, lua_State* L)
{
    if (R->lastL == L)
        return R->lastT;
    auto it = R->th.find(L);
    if (it == R->th.end())
    {
        ReconThread t;
        t.tid = R->next_tid++;
        t.stack = L->stack;
        t.stacksize = L->stacksize;
        it = R->th.emplace(L, std::move(t)).first;
    }
    R->lastL = L;
    R->lastT = &it->second;
    return R->lastT;
}

static void recon_close_uv(RoveRecon* R, lua_State* L, StkId level)
{
    for (UpVal* uv = L->openupval; uv != nullptr && uv->v >= level; uv = uv->u.open.threadnext)
    {
        R->w.push_back(RK_MOVEUV);
        R->w.push_back(uint64_t(uintptr_t(uv->v)));
        R->w.push_back(uint64_t(uintptr_t(&uv->u.value)));
    }
}

static inline void recon_header(RoveRecon* R, uint64_t w0, uint64_t w1)
{
    R->w.push_back(w0 | (uint64_t(R->sc.size() / 2) << 8));
    R->w.push_back(w1);
}

static void recon_flush_pending(RoveRecon* R, lua_State* L, ReconFrame& F, uint32_t pcnow)
{
    uint8_t kind = F.pend;
    F.pend = RP_NONE;
    if (kind == RP_FAST && pcnow != F.fast_call + 1)
        return; // the builtin declined: its fallback code and CALL follow
    if (kind == RP_REBASE)
        return;
    StkId ra = L->base + F.pend_ra;
    int n = F.pend_n < 0 ? int(L->top - ra) : F.pend_n;
    if (n < 0 || n > 4096)
        n = 0;
    R->sc.clear();
    for (int i = 0; i < n; i++)
        recon_val(R, R->sc, ra + i);
    uint64_t nv = R->sc.size() / 2;
    if (nv > 255)
    {
        R->sc.resize(255 * 2);
        nv = 255;
    }
    R->w.push_back(RK_POST | (nv << 8) | (uint64_t(F.pend_pc) << 32));
    R->w.push_back(F.serial);
    R->w.insert(R->w.end(), R->sc.begin(), R->sc.end());
}

static inline void recon_pend(ReconFrame& F, uint32_t pc, int ra, int n)
{
    F.pend = RP_REGS;
    F.pend_pc = pc;
    F.pend_ra = ra;
    F.pend_n = n;
}

static inline TValue* recon_k(Proto* p, uint32_t i)
{
    return i < uint32_t(p->sizek) ? &p->k[i] : nullptr;
}

static void recon_upref(RoveRecon* R, Closure* cl, int idx, const TValue** val, uint64_t* loc)
{
    TValue* ur = &cl->l.uprefs[idx];
    if (ttisupval(ur))
    {
        UpVal* uv = upvalue(ur);
        *val = uv->v;
        *loc = uint64_t(uintptr_t(uv->v));
    }
    else
    {
        *val = ur;
        *loc = uint64_t(uintptr_t(ur));
    }
}

extern "C" void rove_envlog_recon_op(lua_State* L, const Instruction* pc)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->active || !E->recon || !E->recon->on)
        return;
    RoveRecon* R = E->recon;
    if (++R->ops > R->max_ops || R->w.size() > R->max_words)
    {
        recon_stop(R, 1);
        return;
    }
    ReconThread* T = recon_thread(R, L);
    if (T->stack != L->stack)
    {
        R->w.push_back(RK_RESTACK);
        R->w.push_back(uint64_t(uintptr_t(T->stack)));
        R->w.push_back(uint64_t(uintptr_t(L->stack)));
        R->w.push_back(uint64_t(T->stacksize) * sizeof(TValue));
        T->stack = L->stack;
        T->stacksize = L->stacksize;
    }
    CallInfo* ci = L->ci;
    Closure* cl = clvalue(ci->func);
    Proto* p = cl->l.p;
    int depth = int(ci - L->base_ci);
    ptrdiff_t boff = L->base - L->stack;
    uint32_t ipc = uint32_t(pc - p->code);

    while (!T->fr.empty())
    {
        ReconFrame& f = T->fr.back();
        if (f.depth > depth)
        {
            R->w.push_back(RK_UNWIND);
            R->w.push_back(f.serial);
            T->fr.pop_back();
            continue;
        }
        if (f.depth == depth && (f.cl != cl || f.boff != boff))
        {
            if (f.cl == cl && f.pend == RP_REBASE)
            {
                f.pend = RP_NONE;
                f.boff = boff;
                R->w.push_back(RK_REBASE);
                R->w.push_back(f.serial);
                R->w.push_back(uint64_t(uintptr_t(L->base)));
                break;
            }
            R->w.push_back(RK_UNWIND);
            R->w.push_back(f.serial);
            T->fr.pop_back();
            continue;
        }
        break;
    }
    if (T->fr.empty() || T->fr.back().depth < depth)
    {
        ReconFrame nf;
        nf.depth = depth;
        nf.cl = cl;
        nf.base = L->base;
        nf.boff = boff;
        nf.serial = R->next_serial++;
        nf.pend = RP_NONE;
        nf.pend_pc = 0;
        nf.pend_ra = 0;
        nf.pend_n = 0;
        nf.fast_call = 0;
        uint32_t parent = T->fr.empty() ? 0 : T->fr.back().serial;
        int nargs = p->numparams;
        if (p->is_vararg && ipc == 0)
            nargs = int(L->top - L->base);
        if (nargs < 0 || nargs > 255)
            nargs = 0;
        R->sc.clear();
        recon_val(R, R->sc, ci->func); // describes the closure
        R->sc.clear();
        for (int i = 0; i < nargs; i++)
            recon_val(R, R->sc, L->base + i);
        uint32_t pid = recon_proto(R, p);
        recon_header(R, RK_ENTER | (uint64_t(ipc) << 32), uint64_t(nf.serial) | (uint64_t(parent) << 32));
        R->w.push_back(uint64_t(uintptr_t(cl)));
        R->w.push_back(uint64_t(pid) | (uint64_t(T->tid) << 32));
        R->w.push_back(uint64_t(uintptr_t(L->base)));
        R->w.push_back(uint64_t(uint32_t(depth)) | (uint64_t(uint32_t(nargs)) << 32));
        R->w.insert(R->w.end(), R->sc.begin(), R->sc.end());
        T->fr.push_back(nf);
    }
    ReconFrame& F = T->fr.back();
    if (F.pend != RP_NONE)
        recon_flush_pending(R, L, F, ipc);

    Instruction insn = *pc;
    uint8_t op = uint8_t(LUAU_INSN_OP(insn));
    uint32_t aux = (ipc + 1 < uint32_t(p->sizecode)) ? pc[1] : 0;
    StkId base = L->base;
    int A = LUAU_INSN_A(insn), B = LUAU_INSN_B(insn), C = LUAU_INSN_C(insn);
    R->sc.clear();
    bool rec = true;
    uint64_t extra = 0; // w1's high half: a fast call's CALL register
    switch (op)
    {
    case LOP_NOP:
    case LOP_BREAK:
    case LOP_COVERAGE:
    case LOP_CAPTURE:
    case LOP_NATIVECALL:
        rec = false;
        break;
    case LOP_PREPVARARGS:
        rec = false;
        F.pend = RP_REBASE;
        break;
    case LOP_LOADNIL:
    case LOP_LOADB:
    case LOP_LOADN:
    case LOP_LOADK:
    case LOP_LOADKX:
    case LOP_GETGLOBAL:
    case LOP_GETIMPORT:
    case LOP_NEWCLOSURE:
    case LOP_DUPCLOSURE:
    case LOP_NEWTABLE:
    case LOP_DUPTABLE:
        if (op == LOP_GETGLOBAL)
            if (TValue* kv = recon_k(p, aux))
                recon_val(R, R->sc, kv);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_MOVE:
        recon_val(R, R->sc, base + B);
        break;
    case LOP_SETGLOBAL:
        recon_val(R, R->sc, base + A);
        if (TValue* kv = recon_k(p, aux))
            recon_val(R, R->sc, kv);
        break;
    case LOP_GETUPVAL:
    case LOP_SETUPVAL:
    {
        const TValue* v;
        uint64_t loc;
        recon_upref(R, cl, B, &v, &loc);
        recon_val(R, R->sc, op == LOP_GETUPVAL ? v : base + A);
        R->sc.push_back(RV_LOC); // the location as a pseudo-value
        R->sc.push_back(loc);
        break;
    }
    case LOP_CLOSEUPVALS:
        recon_close_uv(R, L, base + A);
        rec = false;
        break;
    case LOP_GETTABLE:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        recon_val(R, R->sc, base + C);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_SETTABLE:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        recon_val(R, R->sc, base + C);
        recon_val(R, R->sc, base + A);
        break;
    case LOP_GETTABLEKS:
    case LOP_GETUDATAKS:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        if (TValue* kv = recon_k(p, aux))
            recon_val(R, R->sc, kv);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_SETTABLEKS:
    case LOP_SETUDATAKS:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        if (TValue* kv = recon_k(p, aux))
            recon_val(R, R->sc, kv);
        recon_val(R, R->sc, base + A);
        break;
    case LOP_GETTABLEN:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        recon_val_num(R->sc, double(C + 1));
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_SETTABLEN:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        recon_val_num(R->sc, double(C + 1));
        recon_val(R, R->sc, base + A);
        break;
    case LOP_NAMECALL:
    case LOP_NAMECALLUDATA:
        recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        if (TValue* kv = recon_k(p, aux))
            recon_val(R, R->sc, kv);
        recon_pend(F, ipc, A, 2);
        break;
    case LOP_CALL:
    {
        int nargs = B == 0 ? int(L->top - (base + A) - 1) : B - 1;
        if (nargs < 0 || nargs > 250)
            nargs = 0;
        for (int i = 0; i <= nargs; i++)
            recon_val(R, R->sc, base + A + i);
        recon_pend(F, ipc, A, C == 0 ? -1 : C - 1);
        break;
    }
    case LOP_RETURN:
    {
        int n = B == 0 ? int(L->top - (base + A)) : B - 1;
        if (n < 0 || n > 250)
            n = 0;
        for (int i = 0; i < n; i++)
            recon_val(R, R->sc, base + A + i);
        break;
    }
    case LOP_JUMPIF:
    case LOP_JUMPIFNOT:
        recon_val(R, R->sc, base + A);
        break;
    case LOP_JUMPIFEQ:
    case LOP_JUMPIFLE:
    case LOP_JUMPIFLT:
    case LOP_JUMPIFNOTEQ:
    case LOP_JUMPIFNOTLE:
    case LOP_JUMPIFNOTLT:
        recon_val(R, R->sc, base + A);
        recon_val(R, R->sc, base + (aux & 0xff));
        break;
    case LOP_JUMPXEQKNIL:
        recon_val(R, R->sc, base + A);
        break;
    case LOP_JUMPXEQKB:
        recon_val(R, R->sc, base + A);
        R->sc.push_back(RV_BOOL);
        R->sc.push_back(aux & 1);
        break;
    case LOP_JUMPXEQKN:
    case LOP_JUMPXEQKS:
        recon_val(R, R->sc, base + A);
        if (TValue* kv = recon_k(p, aux & 0xffffff))
            recon_val(R, R->sc, kv);
        break;
    case LOP_ADD:
    case LOP_SUB:
    case LOP_MUL:
    case LOP_DIV:
    case LOP_MOD:
    case LOP_POW:
    case LOP_IDIV:
    case LOP_AND:
    case LOP_OR:
        recon_val(R, R->sc, base + B);
        recon_val(R, R->sc, base + C);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_ADDK:
    case LOP_SUBK:
    case LOP_MULK:
    case LOP_DIVK:
    case LOP_MODK:
    case LOP_POWK:
    case LOP_IDIVK:
    case LOP_ANDK:
    case LOP_ORK:
        recon_val(R, R->sc, base + B);
        if (TValue* kv = recon_k(p, C))
            recon_val(R, R->sc, kv);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_SUBRK:
    case LOP_DIVRK:
        if (TValue* kv = recon_k(p, B))
            recon_val(R, R->sc, kv);
        recon_val(R, R->sc, base + C);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_CONCAT:
        for (int i = B; i <= C; i++)
            recon_val(R, R->sc, base + i);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_NOT:
    case LOP_MINUS:
    case LOP_LENGTH:
        if (op == LOP_LENGTH)
            recon_snap(R, base + B);
        recon_val(R, R->sc, base + B);
        recon_pend(F, ipc, A, 1);
        break;
    case LOP_SETLIST:
    {
        int n = C == 0 ? int(L->top - (base + B)) : C - 1;
        if (n < 0 || n > 4096)
            n = 0;
        recon_snap(R, base + A);
        recon_val(R, R->sc, base + A);
        recon_val_num(R->sc, double(aux));
        for (int i = 0; i < n; i++)
            recon_val(R, R->sc, base + B + i);
        break;
    }
    case LOP_FORNPREP:
    case LOP_FORNLOOP:
        recon_val(R, R->sc, base + A);
        recon_val(R, R->sc, base + A + 1);
        recon_val(R, R->sc, base + A + 2);
        if (op == LOP_FORNLOOP)
            recon_pend(F, ipc, A + 2, 1);
        break;
    case LOP_FORGPREP:
    case LOP_FORGPREP_INEXT:
    case LOP_FORGPREP_NEXT:
        recon_snap(R, base + A + 1);
        recon_val(R, R->sc, base + A);
        recon_val(R, R->sc, base + A + 1);
        recon_val(R, R->sc, base + A + 2);
        recon_pend(F, ipc, A, 3);
        break;
    case LOP_FORGLOOP:
        recon_val(R, R->sc, base + A);
        recon_val(R, R->sc, base + A + 1);
        recon_val(R, R->sc, base + A + 2);
        recon_pend(F, ipc, A + 3, int(aux & 0xff));
        break;
    case LOP_GETVARARGS:
        recon_pend(F, ipc, A, B == 0 ? -1 : B - 1);
        break;
    case LOP_FASTCALL:
    case LOP_FASTCALL1:
    case LOP_FASTCALL2:
    case LOP_FASTCALL2K:
    case LOP_FASTCALL3:
    {
        uint32_t callpc = ipc + 1 + uint32_t(C);
        if (callpc >= uint32_t(p->sizecode) || LUAU_INSN_OP(p->code[callpc]) != LOP_CALL)
        {
            rec = false;
            break;
        }
        Instruction call = p->code[callpc];
        int ca = LUAU_INSN_A(call);
        extra = uint64_t(uint32_t(ca));
        if (op == LOP_FASTCALL)
        {
            int nargs = LUAU_INSN_B(call) == 0 ? int(L->top - (base + ca) - 1) : int(LUAU_INSN_B(call)) - 1;
            if (nargs < 0 || nargs > 250)
                nargs = 0;
            for (int i = 1; i <= nargs; i++)
                recon_val(R, R->sc, base + ca + i);
        }
        else
        {
            recon_val(R, R->sc, base + B);
            if (op == LOP_FASTCALL2)
                recon_val(R, R->sc, base + (aux & 0xff));
            else if (op == LOP_FASTCALL2K)
            {
                if (TValue* kv = recon_k(p, aux))
                    recon_val(R, R->sc, kv);
            }
            else if (op == LOP_FASTCALL3)
            {
                recon_val(R, R->sc, base + (aux & 0xff));
                recon_val(R, R->sc, base + ((aux >> 8) & 0xff));
            }
        }
        int nres = int(LUAU_INSN_C(call)) - 1;
        F.pend = RP_FAST;
        F.pend_pc = ipc;
        F.pend_ra = ca;
        F.pend_n = nres;
        F.fast_call = callpc;
        break;
    }
    default:
        // An op the reconstruction does not model: the Rust side forgets
        // what it knew of the frame's registers (their next reads are leaves).
        break;
    }
    if (!rec)
        return;
    uint64_t nv = R->sc.size() / 2;
    if (nv > 255)
    {
        R->sc.resize(255 * 2);
        nv = 255;
    }
    R->w.push_back(RK_OP | (nv << 8) | (uint64_t(op) << 16) | (uint64_t(ipc) << 32));
    R->w.push_back(uint64_t(F.serial) | (extra << 32));
    R->w.push_back(uint64_t(insn) | (uint64_t(aux) << 32));
    R->w.insert(R->w.end(), R->sc.begin(), R->sc.end());
    if (op == LOP_RETURN)
    {
        recon_close_uv(R, L, base);
        T->fr.pop_back();
    }
}

// A freed object the trace named by address: the address can be reused.
static void recon_freeobj(RoveRecon* R, GCObject* o)
{
    if (!R->on)
        return;
    if (o->gch.tt == LUA_TSTRING)
    {
        auto it = R->strs.find(&o->ts);
        if (it == R->strs.end())
            return;
        R->w.push_back(RK_FREE | (1u << 8) | (uint64_t(it->second) << 32));
        R->w.push_back(uint64_t(uintptr_t(o)));
        R->strs.erase(it);
        return;
    }
    if (R->objs.erase(o))
    {
        R->snapped.erase(o);
        R->w.push_back(RK_FREE);
        R->w.push_back(uint64_t(uintptr_t(o)));
    }
}

// Starts recording (rove_envlog_begin has run). Budgets: ops, stream words,
// snapshot entries, string bytes.
extern "C" void rove_envlog_recon_config(lua_State* L, uint64_t max_ops, uint64_t max_words, uint64_t max_snap, uint64_t max_str)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || E->recon)
        return;
    RoveRecon* R = new RoveRecon();
    R->max_ops = max_ops;
    R->max_words = size_t(max_words);
    R->max_snap = max_snap;
    R->max_str = size_t(max_str);
    R->on = true;
    E->recon = R;
    rove_envrecon_runs++;
    rove_envrecon_on = true;
}

struct RoveReconOut
{
    const uint64_t* w;
    size_t n;
    uint64_t ops;
    uint8_t cut;
};

// Stops recording and appends the proto records; the stream stays valid
// until rove_envlog_recon_free (or the run's end).
extern "C" void rove_envlog_recon_take(lua_State* L, RoveReconOut* out)
{
    memset(out, 0, sizeof(*out));
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->recon)
        return;
    RoveRecon* R = E->recon;
    bool was_on = R->on;
    if (was_on)
    {
        // Strings named from here on are interned again (fresh ids).
        R->on = false;
        if (--rove_envrecon_runs <= 0)
        {
            rove_envrecon_runs = 0;
            rove_envrecon_on = false;
        }
    }
    R->strs.clear();
    R->str_used = 0;
    R->max_str = 1 << 20;
    for (size_t i = 0; i < R->plist.size(); i++)
    {
        Proto* p = R->plist[i];
        uint32_t name = p->debugname ? recon_str(R, p->debugname) : 0;
        uint32_t src = p->source ? recon_str(R, p->source) : 0;
        std::vector<uint32_t> lvn(p->sizelocvars), upn(p->sizeupvalues);
        for (int j = 0; j < p->sizelocvars; j++)
            lvn[j] = p->locvars[j].varname ? recon_str(R, p->locvars[j].varname) : 0;
        for (int j = 0; j < p->sizeupvalues; j++)
            upn[j] = p->upvalues[j] ? recon_str(R, p->upvalues[j]) : 0;
        R->w.push_back(RK_PROTO | (uint64_t(i + 1) << 32));
        R->w.push_back(uint64_t(uint32_t(p->linedefined)) | (uint64_t(p->numparams) << 32) | (uint64_t(p->is_vararg) << 40) | (uint64_t(p->sizeupvalues & 0xff) << 48));
        R->w.push_back(uint64_t(uint32_t(p->sizecode)) | (uint64_t(uint32_t(p->sizelocvars)) << 32));
        R->w.push_back(uint64_t(name) | (uint64_t(src) << 32));
        for (int j = 0; j < p->sizecode; j += 2)
        {
            uint64_t a = uint32_t(p->lineinfo ? luaG_getline(p, j) : 0);
            uint64_t b = (j + 1 < p->sizecode && p->lineinfo) ? uint32_t(luaG_getline(p, j + 1)) : 0;
            R->w.push_back(a | (b << 32));
        }
        for (int j = 0; j < p->sizelocvars; j++)
        {
            R->w.push_back(uint64_t(lvn[j]) | (uint64_t(p->locvars[j].reg) << 32));
            R->w.push_back(uint64_t(uint32_t(p->locvars[j].startpc)) | (uint64_t(uint32_t(p->locvars[j].endpc)) << 32));
        }
        for (int j = 0; j < p->sizeupvalues; j++)
            R->w.push_back(upn[j]);
    }
    out->w = R->w.data();
    out->n = R->w.size();
    out->ops = R->ops;
    out->cut = R->cut ? 1 : 0;
}

static void recon_free(RoveEnvlog* E)
{
    if (!E->recon)
        return;
    if (E->recon->on && --rove_envrecon_runs <= 0)
    {
        rove_envrecon_runs = 0;
        rove_envrecon_on = false;
    }
    delete E->recon;
    E->recon = nullptr;
}

extern "C" void rove_envlog_recon_free(lua_State* L)
{
    RoveEnvlog* E = L->global->rovepins;
    if (E)
        recon_free(E);
}
