// Rove env logger: the engine side of rust-client's rust_host/envlog
// (design: ~/relcheck/envlog/DESIGN.md §3).
//
// The interpreter's single-step dispatch calls rove_envlog_op for threads in
// the run's thread set (ROVE_THREAD_ENVLOG) running the script's own code
// (PEF_ROVE_ENVLOG). The hook only copies: it reads TValues raw, pins the GC
// objects it saw in a GC root list (global_State::rovepins, never a Lua
// object), and appends plain records. It makes no Lua allocation, calls no
// metamethod, never errors or yields, and touches no register, top or savedpc.
// Results of a call (or a read) are taken at the first dispatch after it, on
// the same frame (ROVE_THREAD_ENVPENDING makes every op of that thread reach
// the hook while it waits). The Rust side drains the records after each
// resume and turns them into events.
#include <climits>
#include "lstate.h"
#include "lobject.h"
#include "lgc.h"
#include "ldebug.h"
#include "ldo.h"
#include "lstring.h"
#include "ltable.h"
#include "lfunc.h"
#include "lapi.h"
#include "Luau/Bytecode.h"

#include <chrono>
#include <string.h>
#include <unordered_map>
#include <unordered_set>
#include <vector>

LUAU_FASTFLAG(LuauFastpcall)

// Record kinds (mirrored in rust_host/envlog/raw.rs).
enum RoveEnvRecOp : uint8_t
{
    REC_GETGLOBAL = 1, // vals: [name]            result: [value]
    REC_SETGLOBAL,     // vals: [name, value]
    REC_GETIMPORT,     // vals: [n1, n2?, n3?]    result: [value]
    REC_GETKEY,        // vals: [target, key]     result: [value]   (aux: 1 = target is a watched table)
    REC_SETKEY,        // vals: [target, key, value]                (aux as above)
    REC_CALL,          // vals: [callee, method|nil, args...] result: values  (flags: REC_F_NAMECALL)
    REC_FASTCALL,      // vals: [args...]          result: values   (aux: builtin id)
    REC_ITERATE,       // vals: [table]
    REC_RESULT,        // vals: values             (token: the call's; aux: RoveEnvResult)
    REC_BORN,          // vals: [function]         (tid: child; extra: parent tid; token: the parent's call; aux: how)
    REC_END,           // vals: values or [message] (aux: 0 returned, 1 errored, 2 killed)
    REC_DROPPED,       // a read the dedupe dropped (kept for indices)
};

enum RoveEnvResult : uint32_t
{
    RES_OK = 0,
    RES_ERRORED = 1,
    RES_LOST = 2,
    RES_NEVER = 3,
    RES_DROP = 4, // the record never happened (a fast call's fallback ran)
};

#define REC_F_NAMECALL 1
#define REC_F_THROUGH_HOOK 2 // the namecall ran the script's own __namecall
#define REC_F_MULTRET_CUT 4  // more values than kept

// Mirrored in Rust (#[repr(C)]); keep the field order and sizes.
struct RoveEnvRec
{
    uint8_t op;
    uint8_t flags;
    uint16_t opcode;
    uint32_t tid;
    uint32_t token;
    uint32_t aux;
    const void* proto;
    const void* closure;
    uint32_t pc;
    int32_t line;
    uint32_t depth;
    uint32_t val0;
    uint32_t nvals;
    uint32_t extra; // REC_BORN: the parent's tid
    uint64_t t_us;
};

static const uint32_t kMaxVals = 32;          // per record
static const size_t kMaxRecords = 1000000;    // per flush
static const size_t kMaxPins = 1000000;       // per flush
static const size_t kDedupe = 256;

struct RovePending
{
    int ci;
    const Instruction* expect;
    ptrdiff_t ra;
    int nres;
    uint32_t token;
    uint32_t rec; // index in recs (this flush) or UINT32_MAX
    const Closure* cl;
    uint8_t kind; // the request's RoveEnvRecOp
    uint64_t t0;
    const Instruction* at; // the instruction that made it
};

struct RoveNamecall
{
    int ci;
    ptrdiff_t ra;
    TValue self;
    TString* method;
    bool quiet;
    bool through_hook;
};

struct RoveThread
{
    uint32_t tid;
    std::vector<RovePending> pending;
    RoveNamecall nc;
    bool has_nc;
    bool ended = false;
    // The CALL waiting on the top pending was dispatched again before it
    // ran (its VM_INTERRUPT yielded: the scheduler's time slice): the
    // re-dispatch is the same call, not a second one.
    bool redo = false;
};

struct RoveSeen
{
    const void* proto;
    uint32_t pc;
    uint32_t tt;
    uint64_t bits;
    uint64_t target;
};

struct RoveEnvlog
{
    bool active;
    std::vector<GCObject*> pins;
    std::vector<GCObject*> taint;   // held for the run
    std::vector<RoveEnvRec> recs;
    std::vector<TValue> vals;
    std::unordered_map<lua_State*, RoveThread> threads;
    std::unordered_map<const Proto*, uint32_t> chunk_of;
    std::unordered_set<const void*> quiet;       // closures counted, not logged
    std::unordered_set<const void*> chunk_roots; // loaded chunk protos: calls into them are events
    std::unordered_map<const void*, uint64_t> quiet_counts;
    LuaTable* watched[16];
    int nwatched;
    LuaTable* quiet_mt[64]; // datatype metatables: their userdata are not tracked
    int nquiet_mt;
    RoveSeen seen[kDedupe];
    uint32_t next_tid;
    uint32_t next_token;
    uint64_t reads_dropped;
    uint64_t overflow;
    uint64_t unpinned;
    std::chrono::steady_clock::time_point t0;
    // Objects Rust gave a per-run identity (a vid, a method name) by
    // address, and those of them the GC freed since Rust last asked: their
    // addresses can be handed out again, so Rust forgets them.
    std::unordered_set<const void*> ided;
    std::vector<const void*> freed;
};

extern "C" bool rove_envlog_ops[256] = {};

static uint64_t now_us(RoveEnvlog* E)
{
    return uint64_t(std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - E->t0).count());
}

static inline RoveEnvlog* envlog_of(lua_State* L)
{
    RoveEnvlog* E = L->global->rovepins;
    return (E && E->active) ? E : nullptr;
}

static void pin(RoveEnvlog* E, global_State* g, GCObject* o)
{
    if (E->pins.size() >= kMaxPins)
    {
        E->unpinned++;
        return;
    }
    // No barrier needed: atomic() marks every pin again before the sweep,
    // and the object is reachable from the stack or a constant right now.
    E->pins.push_back(o);
    (void)g;
}

static uint32_t push_val(RoveEnvlog* E, lua_State* L, const TValue* o)
{
    uint32_t at = uint32_t(E->vals.size());
    TValue v;
    if (iscollectable(o) && E->pins.size() >= kMaxPins)
    {
        // Past the pin cap only the type and identity survive: a light
        // userdata stands for it, with the type in `extra`.
        E->unpinned++;
        setpvalue(&v, gcvalue(o), 0);
        v.extra[0] = 0x7fff0000 | o->tt;
    }
    else
    {
        v = *o;
        if (iscollectable(o))
            pin(E, L->global, gcvalue(o));
    }
    E->vals.push_back(v);
    return at;
}

static RoveEnvRec* new_rec(RoveEnvlog* E, lua_State* L, uint8_t op, uint32_t tid, const Instruction* pc)
{
    if (E->recs.size() >= kMaxRecords)
    {
        E->overflow++;
        return nullptr;
    }
    E->recs.emplace_back();
    RoveEnvRec* r = &E->recs.back();
    memset(r, 0, sizeof(*r));
    r->op = op;
    r->tid = tid;
    r->val0 = uint32_t(E->vals.size());
    if (pc && L->ci != L->base_ci && ttisfunction(L->ci->func) && !clvalue(L->ci->func)->isC)
    {
        Closure* cl = clvalue(L->ci->func);
        Proto* p = cl->l.p;
        r->opcode = LUAU_INSN_OP(*pc);
        r->proto = p;
        r->closure = cl;
        r->pc = uint32_t(pc - p->code);
        r->line = luaG_getline(p, int(r->pc));
        // The caller's closure stays alive until the flush reads its proto.
        pin(E, L->global, obj2gco(cl));
    }
    r->depth = uint32_t(L->ci - L->base_ci);
    r->t_us = now_us(E);
    return r;
}

static inline void add_val(RoveEnvlog* E, lua_State* L, RoveEnvRec* r, const TValue* o)
{
    if (r->nvals >= kMaxVals)
    {
        r->flags |= REC_F_MULTRET_CUT;
        return;
    }
    push_val(E, L, o);
    r->nvals++;
}

static bool is_watched(RoveEnvlog* E, const TValue* o)
{
    if (!ttistable(o))
        return false;
    LuaTable* h = hvalue(o);
    for (int i = 0; i < E->nwatched; i++)
        if (E->watched[i] == h)
            return true;
    return false;
}

// Instances, signals, connections, Enum items, Drawing objects, executor
// userdata: every userdata but the datatypes (Vector3, CFrame, ...).
static bool is_tracked_ud(RoveEnvlog* E, const TValue* o)
{
    if (!ttisuserdata(o))
        return false;
    LuaTable* mt = uvalue(o)->metatable;
    for (int i = 0; i < E->nquiet_mt; i++)
        if (E->quiet_mt[i] == mt)
            return false;
    return true;
}

static RoveThread* thread_of(RoveEnvlog* E, lua_State* L)
{
    auto it = E->threads.find(L);
    return it == E->threads.end() ? nullptr : &it->second;
}

static void set_pending_bit(lua_State* L, RoveThread* t)
{
    if (t->pending.empty())
    {
        L->rovecalls &= ~ROVE_THREAD_ENVPENDING;
        L->rovependingci = INT_MAX;
    }
    else
    {
        L->rovecalls |= ROVE_THREAD_ENVPENDING;
        L->rovependingci = t->pending.back().ci;
    }
}

static void push_pending(RoveEnvlog* E, lua_State* L, RoveThread* t, uint8_t kind, const Instruction* expect, StkId ra, int nres, uint32_t token, size_t rec, const Instruction* at)
{
    RovePending p;
    p.at = at;
    p.ci = int(L->ci - L->base_ci);
    p.expect = expect;
    p.ra = savestack(L, ra);
    p.nres = nres;
    p.token = token;
    p.rec = uint32_t(rec);
    p.cl = clvalue(L->ci->func);
    p.kind = kind;
    p.t0 = now_us(E);
    t->pending.push_back(p);
    L->rovecalls |= ROVE_THREAD_ENVPENDING;
    L->rovependingci = p.ci;
}

static uint64_t value_bits(const TValue* o)
{
    uint64_t bits = 0;
    memcpy(&bits, &o->value, sizeof(bits));
    return bits;
}

// A read whose (site, target, value) was seen last time at this site is
// dropped: loops read the same globals and properties over and over.
static bool dedupe_read(RoveEnvlog* E, const RovePending& p, const RoveEnvRec& req, const TValue* value)
{
    uint64_t target = 0;
    if (req.op == REC_GETKEY && req.nvals > 0)
        target = value_bits(&E->vals[req.val0]);
    size_t slot = (size_t(uintptr_t(req.proto)) ^ (size_t(req.pc) * 2654435761u)) % kDedupe;
    RoveSeen& s = E->seen[slot];
    uint64_t bits = value_bits(value);
    uint32_t tt = uint32_t(value->tt);
    if (ttisnumber(value) || ttisboolean(value))
        ; // the bits are the value
    if (s.proto == req.proto && s.pc == req.pc && s.tt == tt && s.bits == bits && s.target == target)
        return true;
    s.proto = req.proto;
    s.pc = req.pc;
    s.tt = tt;
    s.bits = bits;
    s.target = target;
    return false;
}

static void close_pending(RoveEnvlog* E, lua_State* L, RoveThread* t, const RovePending& p, uint32_t status, const Instruction* pc)
{
    bool read = p.kind == REC_GETGLOBAL || p.kind == REC_GETIMPORT || p.kind == REC_GETKEY;
    if (status == RES_OK && read && p.rec != UINT32_MAX && p.rec < E->recs.size())
    {
        const TValue* value = restorestack(L, p.ra);
        if (dedupe_read(E, p, E->recs[p.rec], value))
        {
            E->recs[p.rec].op = REC_DROPPED;
            E->reads_dropped++;
            return;
        }
    }
    RoveEnvRec* r = new_rec(E, L, REC_RESULT, t->tid, nullptr);
    if (!r)
        return;
    r->token = p.token;
    r->aux = status;
    r->opcode = p.kind;
    uint64_t now = r->t_us;
    r->pc = uint32_t(now - p.t0 > 0xffffffffu ? 0xffffffffu : now - p.t0); // waited, in µs
    if (status != RES_OK)
        return;
    StkId ra = restorestack(L, p.ra);
    int n = p.nres;
    if (n < 0)
        n = int(L->top - ra);
    if (n < 0)
        n = 0;
    for (int i = 0; i < n; i++)
        add_val(E, L, r, ra + i);
}

// The first hooked dispatch on a thread after a call or read: take its
// results, or see that it unwound.
static void settle(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc)
{
    int ci = int(L->ci - L->base_ci);
    const Closure* cl = clvalue(L->ci->func);
    while (!t->pending.empty())
    {
        RovePending p = t->pending.back();
        if (ci > p.ci)
            break; // a callback of the call runs deeper
        if (ci == p.ci && cl == p.cl && pc == p.at && LUAU_INSN_OP(*pc) == LOP_CALL)
        {
            // CALL's interrupt yielded before the call ran (lvmexecute
            // VM_INTERRUPT: savedpc--, exit) and the resume dispatches it
            // again: still the same pending call.
            t->redo = true;
            break;
        }
        if (ci == p.ci && cl == p.cl && pc > p.at && pc < p.expect)
        {
            LuauOpcode made = LuauOpcode(LUAU_INSN_OP(*p.at));
            if (made == LOP_FASTPCALL || made == LOP_FASTCALL || made == LOP_FASTCALL1 || made == LOP_FASTCALL2 || made == LOP_FASTCALL2K ||
                made == LOP_FASTCALL3)
            {
                // The fast path was not taken (or FASTPCALL's interrupt
                // yielded, which resumes at the fallback): the fallback
                // (GETIMPORT, CALL) runs and is recorded as itself; this
                // record never happened.
                t->pending.pop_back();
                if (p.rec != UINT32_MAX && p.rec < E->recs.size())
                    E->recs[p.rec].op = REC_DROPPED;
                else
                    close_pending(E, L, t, p, RES_DROP, pc);
                break;
            }
        }
        t->pending.pop_back();
        if (ci == p.ci && cl == p.cl)
            close_pending(E, L, t, p, pc == p.expect ? RES_OK : RES_LOST, pc);
        else
            close_pending(E, L, t, p, RES_ERRORED, pc);
        if (ci == p.ci && cl == p.cl)
            break;
    }
    set_pending_bit(L, t);
}

static TValue* kconst(Proto* p, uint32_t i)
{
    return (int(i) < p->sizek) ? &p->k[i] : nullptr;
}

static void rec_getglobal(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    TValue* kv = kconst(p, pc[1]);
    if (!kv)
        return;
    RoveEnvRec* r = new_rec(E, L, REC_GETGLOBAL, t->tid, pc);
    if (!r)
        return;
    add_val(E, L, r, kv);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    push_pending(E, L, t, REC_GETGLOBAL, pc + 2, base + LUAU_INSN_A(insn), 1, r->token, at, pc);
}

static void rec_setglobal(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    TValue* kv = kconst(p, pc[1]);
    if (!kv)
        return;
    RoveEnvRec* r = new_rec(E, L, REC_SETGLOBAL, t->tid, pc);
    if (!r)
        return;
    add_val(E, L, r, kv);
    add_val(E, L, r, base + LUAU_INSN_A(insn));
}

static void rec_getimport(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    uint32_t aux = pc[1];
    int count = int(aux >> 30);
    uint32_t ids[3] = {(aux >> 20) & 1023, (aux >> 10) & 1023, aux & 1023};
    RoveEnvRec* r = new_rec(E, L, REC_GETIMPORT, t->tid, pc);
    if (!r)
        return;
    for (int i = 0; i < count && i < 3; i++)
        if (TValue* kv = kconst(p, ids[i]))
            add_val(E, L, r, kv);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    push_pending(E, L, t, REC_GETIMPORT, pc + 2, base + LUAU_INSN_A(insn), 1, r->token, at, pc);
}

static void rec_getkey(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId target, const TValue* key, StkId ra, int width)
{
    bool watched = is_watched(E, target);
    if (!watched && !is_tracked_ud(E, target))
        return;
    if (!(ttisstring(key) || ttisnumber(key)))
        return;
    RoveEnvRec* r = new_rec(E, L, REC_GETKEY, t->tid, pc);
    if (!r)
        return;
    r->aux = watched ? 1 : 0;
    add_val(E, L, r, target);
    add_val(E, L, r, key);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    push_pending(E, L, t, REC_GETKEY, pc + width, ra, 1, r->token, at, pc);
}

static void rec_setkey(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId target, const TValue* key, StkId value)
{
    bool watched = is_watched(E, target);
    if (!watched && !is_tracked_ud(E, target))
        return;
    if (!(ttisstring(key) || ttisnumber(key)))
        return;
    RoveEnvRec* r = new_rec(E, L, REC_SETKEY, t->tid, pc);
    if (!r)
        return;
    r->aux = watched ? 1 : 0;
    add_val(E, L, r, target);
    add_val(E, L, r, key);
    add_val(E, L, r, value);
}

static void rec_namecall(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base, bool kv16)
{
    Instruction insn = pc[0];
    uint32_t aux = pc[1];
    TValue* kv = kconst(p, kv16 ? LUAU_INSN_AUX_KV16(aux) : aux);
    StkId rb = base + LUAU_INSN_B(insn);
    if (!kv || !ttisstring(kv))
        return;
    t->has_nc = true;
    t->nc.ci = int(L->ci - L->base_ci);
    t->nc.ra = savestack(L, base + LUAU_INSN_A(insn));
    t->nc.self = *rb;
    t->nc.method = tsvalue(kv);
    // Strings, datatypes and the script's own tables: their methods are
    // counted, not logged.
    t->nc.quiet = ttisstring(rb) || ttisnumber(rb) || ttisvector(rb) || (ttisuserdata(rb) && !is_tracked_ud(E, rb)) ||
                  (ttistable(rb) && !is_watched(E, rb));
    t->nc.through_hook = false;
}

static void rec_call(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId base)
{
    Instruction insn = pc[0];
    StkId ra = base + LUAU_INSN_A(insn);
    int nparams = int(LUAU_INSN_B(insn)) - 1;
    int nresults = int(LUAU_INSN_C(insn)) - 1;
    int ci = int(L->ci - L->base_ci);
    bool namecall = t->has_nc && t->nc.ci == ci && t->nc.ra == savestack(L, ra);
    t->has_nc = false;
    if (namecall && t->nc.quiet)
    {
        E->quiet_counts[t->nc.method]++;
        return;
    }
    if (!namecall)
    {
        if (ttisfunction(ra))
        {
            Closure* f = clvalue(ra);
            if (f->isC)
            {
                if (E->quiet.count(f))
                {
                    E->quiet_counts[f]++;
                    return;
                }
            }
            else if ((f->l.p->execflags & PEF_ROVE_ENVLOG) && !E->chunk_roots.count(f->l.p))
                return; // the script's own function: not an event
        }
    }
    RoveEnvRec* r = new_rec(E, L, REC_CALL, t->tid, pc);
    if (!r)
        return;
    if (namecall)
    {
        r->flags |= REC_F_NAMECALL;
        if (ttisfunction(ra) && !clvalue(ra)->isC && (clvalue(ra)->l.p->execflags & PEF_ROVE_ENVLOG))
            r->flags |= REC_F_THROUGH_HOOK;
    }
    add_val(E, L, r, ra);
    TValue method;
    if (namecall)
    {
        setsvalue(L, &method, t->nc.method);
    }
    else
    {
        setnilvalue(&method);
    }
    add_val(E, L, r, &method);
    StkId top = nparams < 0 ? L->top : ra + 1 + nparams;
    for (StkId a = ra + 1; a < top; a++)
        add_val(E, L, r, a);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    push_pending(E, L, t, REC_CALL, pc + 1, ra, nresults, r->token, at, pc);
}

// FASTPCALL (pcall/xpcall in a safe env): the VM skips the GETIMPORT and the
// CALL that follow it, so the protected call is recorded here as the pcall
// CALL would have been: callee pcall/xpcall (the import's cached constant,
// no lookup), args = the target and its arguments, results at the CALL's A.
static void rec_fastpcall(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    int skip = LUAU_INSN_C(insn);
    const Instruction* call = pc + 1 + skip;
    if (LUAU_INSN_OP(*call) != LOP_CALL)
        return;
    StkId ra = base + LUAU_INSN_A(*call);
    int nparams = int(LUAU_INSN_B(*call)) - 1;
    int nresults = int(LUAU_INSN_C(*call)) - 1;
    StkId top = nparams < 0 ? L->top : ra + 1 + nparams;
    if (top <= ra + 1)
        return;
    // The protected target: a call into the script's own function is no
    // event by itself (its body is), as for a plain CALL.
    // Only when the VM takes the fast path (else the fallback CALL that
    // follows is recorded as usual): the checks of LOP_FASTPCALL and
    // luauPF_pcall / luauPF_xpcall.
    int pfid = LUAU_INSN_A(insn);
    int n = int(top - ra - 1);
    if (!FFlag::LuauFastpcall || !clvalue(L->ci->func)->env->safeenv || L->nCcalls > L->baseCcalls)
        return;
    if (pfid == 0 && (n < 1 || !ttisfunction(ra + 1) || L->global->builtinPcall == nullptr))
        return;
    if (pfid == 1 && (n < 2 || !ttisfunction(ra + 1) || !ttisfunction(ra + 2) || L->global->builtinXpcall == nullptr))
        return;
    if (pfid != 0 && pfid != 1)
        return;
    const TValue* target = ra + 1;
    t->has_nc = false;
    if (ttisfunction(target))
    {
        Closure* f = clvalue(target);
        if (f->isC && E->quiet.count(f))
        {
            E->quiet_counts[f]++;
            return;
        }
    }
    // The fallback's GETIMPORT holds pcall/xpcall as a resolved constant.
    TValue callee;
    setnilvalue(&callee);
    if (skip >= 1 && LUAU_INSN_OP(pc[1]) == LOP_GETIMPORT)
    {
        int kd = LUAU_INSN_D(pc[1]);
        if (kd >= 0 && kd < p->sizek && ttisfunction(&p->k[kd]))
            callee = p->k[kd];
    }
    if (ttisnil(&callee))
        setclvalue(L, &callee, pfid == 0 ? L->global->builtinPcall : L->global->builtinXpcall);
    RoveEnvRec* r = new_rec(E, L, REC_CALL, t->tid, pc);
    if (!r)
        return;
    add_val(E, L, r, &callee);
    TValue method;
    setnilvalue(&method);
    add_val(E, L, r, &method);
    for (StkId a = ra + 1; a < top; a++)
        add_val(E, L, r, a);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    push_pending(E, L, t, REC_CALL, call + 1, ra, nresults, r->token, at, pc);
}

static bool interesting_builtin(int bfid)
{
    return bfid == LBF_RAWSET || bfid == LBF_RAWGET || bfid == LBF_RAWEQUAL || bfid == LBF_SETMETATABLE || bfid == LBF_GETMETATABLE;
}

static void rec_fastcall(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    LuauOpcode op = LuauOpcode(LUAU_INSN_OP(insn));
    int bfid = LUAU_INSN_A(insn);
    if (!interesting_builtin(bfid))
        return;
    int c = LUAU_INSN_C(insn);
    const Instruction* call = pc + 1 + c;
    if (LUAU_INSN_OP(*call) != LOP_CALL)
        return;
    StkId ra = base + LUAU_INSN_A(*call);
    int nresults = int(LUAU_INSN_C(*call)) - 1;
    const TValue* args[3] = {nullptr, nullptr, nullptr};
    int nargs = 0;
    TValue kcopy;
    switch (op)
    {
    case LOP_FASTCALL:
    {
        int nparams = int(LUAU_INSN_B(*call)) - 1;
        if (nparams < 0)
            nparams = int(L->top - ra - 1);
        for (int i = 0; i < nparams && i < 3; i++)
            args[nargs++] = ra + 1 + i;
        break;
    }
    case LOP_FASTCALL1:
        args[nargs++] = base + LUAU_INSN_B(insn);
        break;
    case LOP_FASTCALL2:
        args[nargs++] = base + LUAU_INSN_B(insn);
        args[nargs++] = base + pc[1];
        break;
    case LOP_FASTCALL2K:
        args[nargs++] = base + LUAU_INSN_B(insn);
        if (TValue* kv = kconst(p, pc[1]))
        {
            kcopy = *kv;
            args[nargs++] = &kcopy;
        }
        break;
    case LOP_FASTCALL3:
        args[nargs++] = base + LUAU_INSN_B(insn);
        args[nargs++] = base + LUAU_INSN_AUX_A(pc[1]);
        args[nargs++] = base + LUAU_INSN_AUX_B(pc[1]);
        break;
    default:
        return;
    }
    bool touches = false;
    for (int i = 0; i < nargs; i++)
        if (is_watched(E, args[i]) || is_tracked_ud(E, args[i]))
            touches = true;
    if (!touches)
        return;
    RoveEnvRec* r = new_rec(E, L, REC_FASTCALL, t->tid, pc);
    if (!r)
        return;
    r->aux = uint32_t(bfid);
    for (int i = 0; i < nargs; i++)
        add_val(E, L, r, args[i]);
    r->token = ++E->next_token;
    size_t at = E->recs.size() - 1;
    // Success jumps over the CALL; a fallback dispatches it (this record is
    // then closed `lost` and the CALL is logged instead).
    push_pending(E, L, t, REC_FASTCALL, call + 1, ra, nresults, r->token, at, pc);
}

static void rec_iterate(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId base)
{
    Instruction insn = pc[0];
    LuauOpcode op = LuauOpcode(LUAU_INSN_OP(insn));
    StkId ra = base + LUAU_INSN_A(insn);
    const TValue* table = (op == LOP_FORGPREP && ttistable(ra)) ? ra : ra + 1;
    if (!is_watched(E, table))
        return;
    RoveEnvRec* r = new_rec(E, L, REC_ITERATE, t->tid, pc);
    if (!r)
        return;
    add_val(E, L, r, table);
}

extern "C" void rove_envlog_op(lua_State* L, const Instruction* pc)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E)
        return;
    RoveThread* t = thread_of(E, L);
    if (!t)
        return;
    if (L->rovecalls & ROVE_THREAD_ENVPENDING)
        settle(E, L, t, pc);
    LuauOpcode op = LuauOpcode(LUAU_INSN_OP(*pc));
    if (!rove_envlog_ops[op])
        return;
    Closure* cl = clvalue(L->ci->func);
    Proto* p = cl->l.p;
    StkId base = L->base;
    Instruction insn = *pc;
    switch (op)
    {
    case LOP_GETGLOBAL:
        rec_getglobal(E, L, t, pc, p, base);
        break;
    case LOP_SETGLOBAL:
        rec_setglobal(E, L, t, pc, p, base);
        break;
    case LOP_GETIMPORT:
        rec_getimport(E, L, t, pc, p, base);
        break;
    case LOP_GETTABLEKS:
        if (TValue* kv = kconst(p, pc[1]))
            rec_getkey(E, L, t, pc, base + LUAU_INSN_B(insn), kv, base + LUAU_INSN_A(insn), 2);
        break;
    case LOP_GETUDATAKS:
        if (TValue* kv = kconst(p, LUAU_INSN_AUX_KV16(pc[1])))
            rec_getkey(E, L, t, pc, base + LUAU_INSN_B(insn), kv, base + LUAU_INSN_A(insn), 2);
        break;
    case LOP_GETTABLE:
        rec_getkey(E, L, t, pc, base + LUAU_INSN_B(insn), base + LUAU_INSN_C(insn), base + LUAU_INSN_A(insn), 1);
        break;
    case LOP_SETTABLEKS:
        if (TValue* kv = kconst(p, pc[1]))
            rec_setkey(E, L, t, pc, base + LUAU_INSN_B(insn), kv, base + LUAU_INSN_A(insn));
        break;
    case LOP_SETUDATAKS:
        if (TValue* kv = kconst(p, LUAU_INSN_AUX_KV16(pc[1])))
            rec_setkey(E, L, t, pc, base + LUAU_INSN_B(insn), kv, base + LUAU_INSN_A(insn));
        break;
    case LOP_SETTABLE:
        rec_setkey(E, L, t, pc, base + LUAU_INSN_B(insn), base + LUAU_INSN_C(insn), base + LUAU_INSN_A(insn));
        break;
    case LOP_NAMECALL:
        rec_namecall(E, L, t, pc, p, base, false);
        break;
    case LOP_NAMECALLUDATA:
        // Rove registers no udatadirect namecall, so the CALL is never fused
        // here: this back-patches to NAMECALL and the CALL dispatches.
        rec_namecall(E, L, t, pc, p, base, true);
        break;
    case LOP_CALL:
        if (t->redo)
        {
            t->redo = false;
            break;
        }
        rec_call(E, L, t, pc, base);
        break;
    case LOP_FASTPCALL:
        rec_fastpcall(E, L, t, pc, p, base);
        break;
    case LOP_FASTCALL:
    case LOP_FASTCALL1:
    case LOP_FASTCALL2:
    case LOP_FASTCALL2K:
    case LOP_FASTCALL3:
        rec_fastcall(E, L, t, pc, p, base);
        break;
    case LOP_FORGPREP:
    case LOP_FORGPREP_NEXT:
    case LOP_FORGPREP_INEXT:
        rec_iterate(E, L, t, pc, base);
        break;
    default:
        break;
    }
}

// ---------------------------------------------------------------------------
// The run's life (called by rust_host/envlog).

extern "C" int rove_envlog_begin(lua_State* L)
{
    global_State* g = L->global;
    if (g->rovepins)
        return 0;
    RoveEnvlog* E = new RoveEnvlog();
    E->active = true;
    E->nwatched = 0;
    E->nquiet_mt = 0;
    memset(E->seen, 0, sizeof(E->seen));
    E->next_tid = 1;
    E->next_token = 0;
    E->reads_dropped = 0;
    E->overflow = 0;
    E->unpinned = 0;
    E->t0 = std::chrono::steady_clock::now();
    g->rovepins = E;
    static const LuauOpcode ops[] = {LOP_GETGLOBAL, LOP_SETGLOBAL, LOP_GETIMPORT, LOP_GETTABLEKS, LOP_GETUDATAKS, LOP_GETTABLE, LOP_SETTABLEKS,
        LOP_SETUDATAKS, LOP_SETTABLE, LOP_NAMECALL, LOP_NAMECALLUDATA, LOP_CALL, LOP_FASTCALL, LOP_FASTCALL1, LOP_FASTCALL2, LOP_FASTCALL2K,
        LOP_FASTCALL3, LOP_FASTPCALL, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT};
    for (LuauOpcode op : ops)
        rove_envlog_ops[op] = true;
    return 1;
}

// Ends the run: every thread leaves the set (bits cleared) and the state goes.
extern "C" void rove_envlog_end(lua_State* L)
{
    global_State* g = L->global;
    RoveEnvlog* E = g->rovepins;
    if (!E)
        return;
    for (auto& entry : E->threads)
    {
        lua_State* T = entry.first;
        T->rovecalls &= ~ROVE_THREAD_ENVBITS;
        T->singlestep = false;
    }
    // Every marked proto is still alive (the root ones are held in `taint`,
    // the others hang off them): the marks go with the run.
    for (auto& entry : E->chunk_of)
        const_cast<Proto*>(entry.first)->execflags &= ~PEF_ROVE_ENVLOG;
    g->rovepins = nullptr;
    delete E;
}

extern "C" int rove_envlog_active(lua_State* L)
{
    return envlog_of(L) != nullptr;
}

static void mark_tree(RoveEnvlog* E, Proto* p, uint32_t chunk, int depth)
{
    p->execflags |= PEF_ROVE_ENVLOG;
    E->chunk_of[p] = chunk;
    if (depth > 400)
        return;
    for (int i = 0; i < p->sizep; i++)
        mark_tree(E, p->p[i], chunk, depth + 1);
}

// Marks the Luau function at idx (and every function inside it) as the
// script's code, of chunk `chunk`. `root`: calls into it are events (a
// loaded chunk's function). Returns 0 for a C function.
extern "C" int rove_envlog_mark(lua_State* L, int idx, uint32_t chunk, int root)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    if (!E || !o || !ttisfunction(o) || clvalue(o)->isC)
        return 0;
    Proto* p = clvalue(o)->l.p;
    mark_tree(E, p, chunk, 0);
    // Held for the run, so rove_envlog_end can clear the marks again.
    E->taint.push_back(obj2gco(p));
    if (root)
        E->chunk_roots.insert(p);
    return 1;
}

extern "C" int rove_envlog_fn_marked(lua_State* L, int idx)
{
    const TValue* o = luaA_toobject(L, idx);
    return o && ttisfunction(o) && !clvalue(o)->isC && (clvalue(o)->l.p->execflags & PEF_ROVE_ENVLOG) != 0;
}

// Whether the nearest Luau frame under the running C function is the
// script's own code (a sink called by Rove's helper Luau, such as the
// bundled saveinstance, is not the script loading code).
extern "C" int rove_envlog_caller_marked(lua_State* L)
{
    for (CallInfo* ci = L->ci; ci > L->base_ci; ci--)
    {
        if (!ttisfunction(ci->func))
            continue;
        Closure* cl = clvalue(ci->func);
        if (cl->isC)
            continue;
        return (cl->l.p->execflags & PEF_ROVE_ENVLOG) != 0;
    }
    return 0;
}

extern "C" void rove_envlog_watch(lua_State* L, int idx)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    if (!E || !o || !ttistable(o))
        return;
    LuaTable* h = hvalue(o);
    for (int i = 0; i < E->nwatched; i++)
        if (E->watched[i] == h)
            return;
    if (E->nwatched < 16)
    {
        E->watched[E->nwatched++] = h;
        // Watched tables stay alive for the run.
        E->taint.push_back(obj2gco(h));
    }
}

// Datatype userdata (Vector3, CFrame, ...) are not tracked: the metatable
// of the userdata at idx joins the quiet set.
extern "C" void rove_envlog_quiet_mt(lua_State* L, int idx)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    // A datatype value, or its metatable itself.
    if (!E || !o || !((ttisuserdata(o) && uvalue(o)->metatable) || ttistable(o)))
        return;
    LuaTable* mt = ttistable(o) ? hvalue(o) : uvalue(o)->metatable;
    for (int i = 0; i < E->nquiet_mt; i++)
        if (E->quiet_mt[i] == mt)
            return;
    if (E->nquiet_mt < 64)
    {
        E->quiet_mt[E->nquiet_mt++] = mt;
        E->taint.push_back(obj2gco(mt));
    }
}

// A closure that is counted, not logged (math.floor, Vector3.new, ...).
extern "C" void rove_envlog_quiet_fn(lua_State* L, int idx)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    if (!E || !o || !ttisfunction(o))
        return;
    E->quiet.insert(clvalue(o));
    E->taint.push_back(gcvalue(o));
}

// Hold a GC value for the whole run (taint pins, the run's roots).
extern "C" void rove_envlog_hold(lua_State* L, int idx)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    if (!E || !o || !iscollectable(o))
        return;
    if (E->taint.size() < (16u << 20) / sizeof(void*))
        E->taint.push_back(gcvalue(o));
}

extern "C" uint32_t rove_envlog_token(lua_State* L);

static uint32_t register_thread(RoveEnvlog* E, lua_State* L1)
{
    RoveThread& t = E->threads[L1];
    if (t.tid == 0)
        t.tid = E->next_tid++;
    return t.tid;
}

// The thread joins the run's set (tid assigned now, at its birth) and steps.
// Records its birth with `how` and the function at the top of `parent`'s
// stack slot fn_idx (0: none).
extern "C" uint32_t rove_envlog_adopt_fn(lua_State* parent, lua_State* child, uint32_t how, lua_State* fnL, int fn_idx);

extern "C" uint32_t rove_envlog_adopt(lua_State* parent, lua_State* child, uint32_t how, int fn_idx)
{
    return rove_envlog_adopt_fn(parent, child, how, parent, fn_idx);
}

// As rove_envlog_adopt, with the thread's function at fn_idx on fnL's stack
// (the host pushes it on its own state).
extern "C" uint32_t rove_envlog_adopt_fn(lua_State* parent, lua_State* child, uint32_t how, lua_State* fnL, int fn_idx)
{
    RoveEnvlog* E = envlog_of(child);
    if (!E)
        return 0;
    bool fresh = E->threads.find(child) == E->threads.end();
    uint32_t tid = register_thread(E, child);
    child->rovecalls |= ROVE_THREAD_ENVLOG;
    child->singlestep = true;
    if (!fresh)
        return tid;
    RoveEnvRec* r = new_rec(E, child, REC_BORN, tid, nullptr);
    if (!r)
        return tid;
    RoveThread* pt = parent ? thread_of(E, parent) : nullptr;
    r->extra = pt ? pt->tid : 0;
    r->token = parent ? rove_envlog_token(parent) : 0;
    r->aux = how;
    if (parent && pt && parent->ci != parent->base_ci && ttisfunction(parent->ci->func) && !clvalue(parent->ci->func)->isC)
    {
        // Where the parent is: its current Luau frame.
        Closure* cl = clvalue(parent->ci->func);
        Proto* p = cl->l.p;
        const Instruction* pc = parent->ci->savedpc;
        r->proto = p;
        r->closure = cl;
        r->pc = pc ? uint32_t(pcRel(pc, p)) : 0;
        r->line = luaG_getline(p, int(r->pc));
        pin(E, parent->global, obj2gco(cl));
    }
    else if (parent && pt)
    {
        // A C function (task.spawn, coroutine.create) is on top: the Luau
        // frame below it called it.
        for (CallInfo* ci = parent->ci; ci > parent->base_ci; ci--)
        {
            if (ttisfunction(ci->func) && !clvalue(ci->func)->isC)
            {
                Closure* cl = clvalue(ci->func);
                Proto* p = cl->l.p;
                r->proto = p;
                r->closure = cl;
                r->pc = ci->savedpc ? uint32_t(pcRel(ci->savedpc, p)) : 0;
                r->line = luaG_getline(p, int(r->pc));
                pin(E, parent->global, obj2gco(cl));
                break;
            }
        }
    }
    if (fn_idx != 0 && fnL)
    {
        const TValue* f = luaA_toobject(fnL, fn_idx);
        if (f && ttisfunction(f))
            add_val(E, child, r, f);
    }
    return tid;
}

// rove_trace_inherit for coroutine.create/wrap: a child of a logged thread
// is logged.
extern "C" void rove_envlog_inherit(lua_State* parent, lua_State* child, uint32_t how)
{
    if (!(parent->rovecalls & ROVE_THREAD_ENVLOG) || !envlog_of(parent))
        return;
    // The function is on the child's stack (lua_xpush in cocreate).
    RoveEnvlog* E = envlog_of(parent);
    uint32_t tid = rove_envlog_adopt(parent, child, how, 0);
    if (tid && child->top > child->base)
    {
        RoveEnvRec* r = E->recs.empty() ? nullptr : &E->recs.back();
        if (r && r->op == REC_BORN && r->tid == tid)
            add_val(E, child, r, child->top - 1);
    }
}

extern "C" uint32_t rove_envlog_tid(lua_State* L)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E || !(L->rovecalls & ROVE_THREAD_ENVLOG))
        return 0;
    RoveThread* t = thread_of(E, L);
    return t ? t->tid : 0;
}

// The innermost pending call of L (what a sink annotates), 0 if none.
extern "C" uint32_t rove_envlog_token(lua_State* L)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E || !(L->rovecalls & ROVE_THREAD_ENVLOG))
        return 0;
    RoveThread* t = thread_of(E, L);
    if (!t)
        return 0;
    for (auto it = t->pending.rbegin(); it != t->pending.rend(); ++it)
        if (it->token)
            return it->token;
    return 0;
}

// A logged thread ended: close what it still waits for, record the end.
// status: 0 returned (values on L's stack from base), 1 errored (message
// on top), 2 killed.
extern "C" void rove_envlog_thread_end(lua_State* L, int status)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E || !(L->rovecalls & ROVE_THREAD_ENVLOG))
        return;
    RoveThread* t = thread_of(E, L);
    if (!t || t->ended)
        return;
    t->ended = true;
    while (!t->pending.empty())
    {
        RovePending p = t->pending.back();
        t->pending.pop_back();
        close_pending(E, L, t, p, status == 0 ? RES_NEVER : RES_ERRORED, nullptr);
    }
    L->rovecalls &= ~ROVE_THREAD_ENVPENDING;
    RoveEnvRec* r = new_rec(E, L, REC_END, t->tid, nullptr);
    if (!r)
        return;
    r->aux = uint32_t(status);
    // The values or the message are the caller's to add (they know where
    // they are: a coroutine's are on its stack, a task's were moved off).
    if (status == 1 && L->top > L->stack)
        add_val(E, L, r, L->top - 1);
}

// The VM frees L (luaE_freethread): forget it before its address is reused.
extern "C" void rove_envlog_freethread(global_State* g, lua_State* L1)
{
    RoveEnvlog* E = g->rovepins;
    if (!E)
        return;
    E->threads.erase(L1);
    if (!E->ided.empty() && E->ided.erase(L1))
        E->freed.push_back(L1);
}

// The GC frees a function, table or userdata (lgc.cpp freeobj). No Lua
// allocation, no call into Lua.
extern "C" void rove_envlog_freeobj(global_State* g, GCObject* o)
{
    RoveEnvlog* E = g->rovepins;
    if (!E || E->ided.empty())
        return;
    if (E->ided.erase(o))
        E->freed.push_back(o);
}

// Rust keeps something keyed by this object's address: tell it when the
// address is freed (rove_envlog_take_freed).
extern "C" void rove_envlog_track(lua_State* L, const void* p)
{
    RoveEnvlog* E = L->global->rovepins;
    if (E && p && E->ided.size() < 4000000)
        E->ided.insert(p);
}

// Hands the freed tracked addresses to `fn` and forgets them.
extern "C" void rove_envlog_take_freed(lua_State* L, void (*fn)(const void*, void*), void* user)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || E->freed.empty())
        return;
    std::vector<const void*> list;
    list.swap(E->freed);
    for (const void* p : list)
        fn(p, user);
}

// ---------------------------------------------------------------------------
// The flush: Rust reads the records and values, then clears them.

struct RoveEnvDrain
{
    const RoveEnvRec* recs;
    size_t nrecs;
    const TValue* vals;
    size_t nvals;
    uint64_t reads_dropped;
    uint64_t overflow;
    uint64_t unpinned;
};

extern "C" void rove_envlog_drain(lua_State* L, RoveEnvDrain* out)
{
    RoveEnvlog* E = L->global->rovepins;
    memset(out, 0, sizeof(*out));
    if (!E)
        return;
    out->recs = E->recs.data();
    out->nrecs = E->recs.size();
    out->vals = E->vals.data();
    out->nvals = E->vals.size();
    out->reads_dropped = E->reads_dropped;
    out->overflow = E->overflow;
    out->unpinned = E->unpinned;
}

// Quiet counts: closure or method-name pointer -> n. `fn(key, n, user)`.
extern "C" void rove_envlog_quiet_counts(lua_State* L, void (*fn)(const void*, uint64_t, void*), void* user)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E)
        return;
    for (auto& entry : E->quiet_counts)
        fn(entry.first, entry.second, user);
}

// Pushes vals[from, from + n) onto L's stack (raw copies; each GC value is
// still pinned until rove_envlog_clear).
extern "C" int rove_envlog_push_vals(lua_State* L, size_t from, size_t n)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || from + n > E->vals.size() || !lua_checkstack(L, int(n)))
        return 0;
    for (size_t i = 0; i < n; i++)
    {
        const TValue* v = &E->vals[from + i];
        if (ttislightuserdata(v) && (v->extra[0] & 0x7fff0000) == 0x7fff0000)
        {
            // An unpinned GC value: Rust reads its type from the raw copy.
            lua_pushnil(L);
            continue;
        }
        luaA_pushvalue(L, v);
    }
    return 1;
}

// The chunk id and debug facts of a proto a record names.
extern "C" int rove_envlog_proto_info(lua_State* L, const void* proto, uint32_t* chunk, int* linedefined, const char** name, size_t* namelen)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !proto)
        return 0;
    const Proto* p = static_cast<const Proto*>(proto);
    auto it = E->chunk_of.find(p);
    *chunk = it == E->chunk_of.end() ? 0 : it->second;
    *linedefined = p->linedefined;
    *name = p->debugname ? getstr(p->debugname) : nullptr;
    *namelen = p->debugname ? p->debugname->len : 0;
    return 1;
}

// A pending read's record left in this generation is about to be cleared:
// its index no longer means anything.
extern "C" void rove_envlog_clear(lua_State* L)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E)
        return;
    for (auto& entry : E->threads)
        for (RovePending& p : entry.second.pending)
            p.rec = UINT32_MAX;
    E->recs.clear();
    E->vals.clear();
    E->pins.clear();
    E->quiet_counts.clear();
    E->reads_dropped = 0;
    E->overflow = 0;
    E->unpinned = 0;
    if (E->recs.capacity() > 65536)
        E->recs.shrink_to_fit();
    if (E->vals.capacity() > 262144)
        E->vals.shrink_to_fit();
    if (E->pins.capacity() > 262144)
        E->pins.shrink_to_fit();
}

// Marks the pin lists (lgc.cpp markroot/atomic).
extern "C" void rove_envlog_markpins(global_State* g, void (*mark)(global_State*, GCObject*))
{
    RoveEnvlog* E = g->rovepins;
    if (!E)
        return;
    for (GCObject* o : E->pins)
        mark(g, o);
    for (GCObject* o : E->taint)
        mark(g, o);
    for (auto& entry : E->threads)
        if (entry.second.has_nc)
            if (iscollectable(&entry.second.nc.self))
                mark(g, gcvalue(&entry.second.nc.self));
}

// Test seam: bytes the VM has allocated (H18: the hook allocates nothing).
extern "C" size_t rove_envlog_totalbytes(lua_State* L)
{
    return L->global->totalbytes;
}

// A Luau function's parameters for the log (`function(a, b, ...)`): up to
// `max` names (NULL where the debug info has none), the count and vararg.
extern "C" int rove_envlog_fn_params(lua_State* L, int idx, int* nparams, int* vararg, const char** names, size_t* lens, int max)
{
    const TValue* o = luaA_toobject(L, idx);
    if (!o || !ttisfunction(o) || clvalue(o)->isC)
        return 0;
    const Proto* p = clvalue(o)->l.p;
    *nparams = p->numparams;
    *vararg = p->is_vararg;
    for (int i = 0; i < p->numparams && i < max; i++)
    {
        const LocVar* v = luaF_findlocal(p, i, 0);
        names[i] = v && v->varname ? getstr(v->varname) : nullptr;
        lens[i] = v && v->varname ? v->varname->len : 0;
    }
    return 1;
}

// The prototype of the Luau function at idx (nullptr for a C function). A
// hook replacement runs as a copy (hookfunction clones a Luau replacement),
// so the env log knows the copy's frames by the prototype they share.
extern "C" const void* rove_envlog_fn_proto(lua_State* L, int idx)
{
    const TValue* o = luaA_toobject(L, idx);
    if (!o || !ttisfunction(o) || clvalue(o)->isC)
        return nullptr;
    return clvalue(o)->l.p;
}
