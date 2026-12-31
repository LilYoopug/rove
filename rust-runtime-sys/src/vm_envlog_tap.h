// Rove env logger: the data trace (envcrypto). Included once by
// vm_envlog.cpp, after its records, threads and pendings.
//
// What a script does with data, for the log's data trace and crypto
// section (rust_host/envlog/crypto.rs reads it):
// - light calls (bit32.*, string.*, buffer.*, math.*, utf8.*, table.concat
//   ...; by CALL, by a string's method or by FASTCALL): the first
//   `light_site` calls of each (line, callee) are kept in full (arguments,
//   results, tables as array snapshots, buffers as head bytes), in order;
//   past that they are counted, with the last `ring` calls kept as scalars
//   (results computed here for the pure ones: bit32, string.byte,
//   buffer.read*) and per-line stats (operand ranges, shift amounts, the
//   32-bit constants they use most);
// - calls of the script's own functions: arguments and results, and the
//   calls made inside them (`parent`), up to `fn_site` per line;
// - writes of plain values into the script's own tables (t[i] = v);
// - buffers: snapshots of their bytes where the writing stage changes;
// - the constants of every proto the run marks (algorithm fingerprints).
// Like the rest of the hook it copies only: no Lua allocation, no
// metamethod, nothing a script can observe. Values a kept row holds are
// pinned until the next drain (the flush).

#include "Luau/BytecodeUtils.h"
#include <math.h>

enum RoveTapKind : uint8_t
{
    TAP_LIGHT = 1,
    TAP_SCRIPT = 2,
    TAP_WRITE = 3,
};

enum RoveTapStatus : uint8_t
{
    TS_OPEN = 0,
    TS_OK = 1,
    TS_ERRORED = 2,
    TS_LOST = 3,
    TS_DROP = 4, // a fast call's fallback ran: the CALL is the record
    TS_NEVER = 5,
};

#define TAP_F_NAMECALL 1
#define TAP_F_FAST 2
#define TAP_F_SAMPLE 4 // kept past the budget (a sample)
#define TAP_F_CUT 8    // more arguments than kept

// Pseudo builtin ids of light functions with no fast call (> any LBF_).
enum : uint8_t
{
    TOP_NONE = 0,
    TOP_BUF_TOSTRING = 240,
    TOP_BUF_FROMSTRING,
    TOP_BUF_CREATE,
    TOP_BUF_COPY,
    TOP_BUF_WRITESTRING,
    TOP_BUF_READSTRING,
    TOP_BUF_FILL,
    TOP_STR_REP,
    TOP_STR_FORMAT,
    TOP_TABLE_CONCAT,
    TOP_STR_PACK,
    TOP_STR_UNPACK,
};

struct RoveTapCfg // mirrored in crypto.rs
{
    uint32_t light_site;
    uint32_t light_total;
    uint32_t fn_site;
    uint32_t fn_total;
    uint32_t write_site;
    uint32_t write_total;
    uint32_t snap_elems; // array elements of a table argument
    uint32_t buf_head;   // head bytes of a buffer argument
    uint8_t writes;
    uint8_t deep;
    uint8_t pad[6];
};

struct RoveTapScalar // mirrored
{
    uint8_t tt;   // 0 nil, 1 bool, 2 number, 3 string, 4 buffer, 5 table, 6 other
    uint8_t slen; // bytes in s
    uint16_t pad;
    uint32_t len; // string / buffer length, table array size
    double d;
    char s[16];
};

static const int kTapRingVals = 6;
struct RoveTapRing // mirrored
{
    uint64_t n;
    uint32_t tid;
    uint8_t nv; // values: args then results
    uint8_t na; // of them args
    uint8_t pad0, pad1;
    RoveTapScalar v[kTapRingVals];
};

static const uint32_t kTapRing = 16;
static const uint32_t kTapMaxSites = 1u << 16;
static const uint32_t kTapMaxRings = 4096;

struct RoveTapSite // mirrored
{
    const void* proto;
    const void* callee; // closure, or bfid + 1 for a fast call, or nullptr (a write)
    uint64_t n;         // calls
    uint64_t full;      // kept in full
    uint32_t pc;
    int32_t line;
    uint32_t chunk;
    int32_t fline; // the script callee's linedefined
    int32_t cline; // the caller proto's linedefined
    uint8_t kind;
    uint8_t op; // LBF_ id or TOP_
    uint8_t flags;
    uint8_t nk;
    char fname[40]; // the script callee's name, a namecall's method
    char cname[40]; // the caller proto's name
    double amin[3];
    double amax[3];
    uint32_t shifts;
    uint32_t ring_n;
    uint32_t ring_head;
    uint32_t kv[8];
    uint32_t kc[8];
    uint32_t eq; // writes: key == value
    RoveTapRing* ring;
};

struct RoveTapRow // mirrored
{
    uint32_t id;
    uint32_t site;
    uint32_t parent;
    uint32_t tid;
    uint32_t a0;
    uint32_t na;
    uint32_t depth;
    uint8_t kind;
    uint8_t flags;
    uint8_t status;
    uint8_t pad;
    uint64_t t_us;
    uint64_t n;
};

struct RoveTapRes // mirrored
{
    uint32_t id;
    uint32_t status;
    uint32_t r0;
    uint32_t nr;
    uint32_t p0; // a script call's arguments after it returned (tables and buffers re-read; others nil): items [p0...), np values
    uint32_t np;
};

struct RoveTapItem // mirrored: one value of a row (vals[val]); a table's array snapshot is items [sub0, sub0 + subn)
{
    uint32_t val;
    uint32_t sub0;
    uint32_t subn;
    uint32_t asize;
    uint32_t bytes0;
    uint32_t nbytes;
    uint64_t id;
};

struct RoveTapBufSnap // mirrored
{
    uint64_t buf;
    uint64_t writes;
    uint64_t t_us;
    uint32_t len;
    uint32_t nbytes;
    uint32_t site; // the writer before the snapshot (kNone: none)
    uint32_t why;  // 1 the writing stage changed, 2 tostring, 3 end of run, 4 made
    uint32_t bytes0;
    uint32_t bufno;
};

struct RoveTapProto // mirrored
{
    const void* proto;
    uint32_t chunk;
    int32_t linedefined;
    uint32_t ints0;
    uint32_t nints;
    uint32_t strs0;
    uint32_t nstrs;
    char name[40];
};

struct RoveTapBuf
{
    const Buffer* b;
    uint32_t no;
    uint32_t last_writer;
    uint64_t run_len;
    uint64_t writes;
    uint32_t nsnap;
};

struct RoveTapCache
{
    const Instruction* pc;
    const void* callee;
    uint32_t site;
};

static const uint32_t kTapCache = 4096;
static const uint32_t kTapBufs = 64;
static const size_t kTapPoolMax = 8u << 20;
static const size_t kTapSnapPoolMax = 4u << 20;

struct RoveTap
{
    RoveTapCfg cfg;
    std::vector<RoveTapSite> sites;
    std::unordered_map<uint64_t, uint32_t> site_of; // hash(proto, pc, callee) -> id (chained by value below)
    RoveTapCache cache[kTapCache];
    uint32_t nrings = 0;
    // This flush's rows and values.
    std::vector<RoveTapRow> rows;
    std::vector<RoveTapRes> res;
    std::vector<RoveTapItem> items;
    std::vector<TValue> vals;
    std::vector<uint8_t> pool;
    uint32_t next_row = 0;
    uint64_t light_rows = 0;
    uint64_t fn_rows = 0;
    uint64_t write_rows = 0;
    uint64_t samples = 0;
    // Buffers (held for the run) and their snapshots.
    RoveTapBuf bufs[kTapBufs];
    uint32_t nbufs = 0;
    std::vector<GCObject*> held;
    std::vector<RoveTapBufSnap> snaps;
    std::vector<uint8_t> snap_pool;
    // Constants of the marked protos.
    std::vector<RoveTapProto> protos;
    std::vector<int64_t> ints;
    std::vector<uint32_t> strs; // (offset, len) pairs in str_pool
    std::vector<uint8_t> str_pool;
    std::unordered_set<const Proto*> scanned;
    uint64_t dropped = 0;
    uint64_t fast_quiet[256] = {};
    uint8_t fast_off[256] = {}; // fast-call ids the run's `quiet` list turned off
};

// ---------------------------------------------------------------------------
// Names of the light builtins (Rust registers closures by name; fast calls
// carry the id).

struct RoveTapName
{
    const char* name;
    uint8_t op;
};

static const RoveTapName kTapNames[] = {
    {"bit32.arshift", LBF_BIT32_ARSHIFT},
    {"bit32.band", LBF_BIT32_BAND},
    {"bit32.bnot", LBF_BIT32_BNOT},
    {"bit32.bor", LBF_BIT32_BOR},
    {"bit32.bxor", LBF_BIT32_BXOR},
    {"bit32.btest", LBF_BIT32_BTEST},
    {"bit32.extract", LBF_BIT32_EXTRACT},
    {"bit32.lrotate", LBF_BIT32_LROTATE},
    {"bit32.lshift", LBF_BIT32_LSHIFT},
    {"bit32.replace", LBF_BIT32_REPLACE},
    {"bit32.rrotate", LBF_BIT32_RROTATE},
    {"bit32.rshift", LBF_BIT32_RSHIFT},
    {"bit32.countlz", LBF_BIT32_COUNTLZ},
    {"bit32.countrz", LBF_BIT32_COUNTRZ},
    {"bit32.byteswap", LBF_BIT32_BYTESWAP},
    {"bit32.extract", LBF_BIT32_EXTRACTK},
    {"string.byte", LBF_STRING_BYTE},
    {"string.char", LBF_STRING_CHAR},
    {"string.len", LBF_STRING_LEN},
    {"string.sub", LBF_STRING_SUB},
    {"math.abs", LBF_MATH_ABS},
    {"math.floor", LBF_MATH_FLOOR},
    {"math.ceil", LBF_MATH_CEIL},
    {"math.fmod", LBF_MATH_FMOD},
    {"math.max", LBF_MATH_MAX},
    {"math.min", LBF_MATH_MIN},
    {"math.modf", LBF_MATH_MODF},
    {"math.pow", LBF_MATH_POW},
    {"math.sqrt", LBF_MATH_SQRT},
    {"math.clamp", LBF_MATH_CLAMP},
    {"math.round", LBF_MATH_ROUND},
    {"math.sign", LBF_MATH_SIGN},
    {"math.log", LBF_MATH_LOG},
    {"math.exp", LBF_MATH_EXP},
    {"table.insert", LBF_TABLE_INSERT},
    {"table.unpack", LBF_TABLE_UNPACK},
    {"unpack", LBF_TABLE_UNPACK},
    {"tonumber", LBF_TONUMBER},
    {"tostring", LBF_TOSTRING},
    {"buffer.readi8", LBF_BUFFER_READI8},
    {"buffer.readu8", LBF_BUFFER_READU8},
    {"buffer.writeu8", LBF_BUFFER_WRITEU8},
    {"buffer.writei8", LBF_BUFFER_WRITEU8},
    {"buffer.readi16", LBF_BUFFER_READI16},
    {"buffer.readu16", LBF_BUFFER_READU16},
    {"buffer.writeu16", LBF_BUFFER_WRITEU16},
    {"buffer.writei16", LBF_BUFFER_WRITEU16},
    {"buffer.readi32", LBF_BUFFER_READI32},
    {"buffer.readu32", LBF_BUFFER_READU32},
    {"buffer.writeu32", LBF_BUFFER_WRITEU32},
    {"buffer.writei32", LBF_BUFFER_WRITEU32},
    {"buffer.readf32", LBF_BUFFER_READF32},
    {"buffer.writef32", LBF_BUFFER_WRITEF32},
    {"buffer.readf64", LBF_BUFFER_READF64},
    {"buffer.writef64", LBF_BUFFER_WRITEF64},
    {"buffer.tostring", TOP_BUF_TOSTRING},
    {"buffer.fromstring", TOP_BUF_FROMSTRING},
    {"buffer.create", TOP_BUF_CREATE},
    {"buffer.copy", TOP_BUF_COPY},
    {"buffer.writestring", TOP_BUF_WRITESTRING},
    {"buffer.readstring", TOP_BUF_READSTRING},
    {"buffer.fill", TOP_BUF_FILL},
    {"string.rep", TOP_STR_REP},
    {"string.format", TOP_STR_FORMAT},
    {"table.concat", TOP_TABLE_CONCAT},
    {"string.pack", TOP_STR_PACK},
    {"string.unpack", TOP_STR_UNPACK},
};

// Fast-call builtins that are only counted (by name).
static const RoveTapName kTapQuietNames[] = {
    {"assert", LBF_ASSERT},
    {"type", LBF_TYPE},
    {"typeof", LBF_TYPEOF},
    {"rawlen", LBF_RAWLEN},
    {"select", LBF_SELECT_VARARG},
    {"vector.create", LBF_VECTOR},
    {"math.acos", LBF_MATH_ACOS},
    {"math.asin", LBF_MATH_ASIN},
    {"math.atan2", LBF_MATH_ATAN2},
    {"math.atan", LBF_MATH_ATAN},
    {"math.cosh", LBF_MATH_COSH},
    {"math.cos", LBF_MATH_COS},
    {"math.deg", LBF_MATH_DEG},
    {"math.frexp", LBF_MATH_FREXP},
    {"math.ldexp", LBF_MATH_LDEXP},
    {"math.log10", LBF_MATH_LOG10},
    {"math.rad", LBF_MATH_RAD},
    {"math.sinh", LBF_MATH_SINH},
    {"math.sin", LBF_MATH_SIN},
    {"math.tanh", LBF_MATH_TANH},
    {"math.tan", LBF_MATH_TAN},
    {"math.lerp", LBF_MATH_LERP},
};

extern "C" const char* rove_envlog_tap_quiet_name(uint32_t op)
{
    for (const RoveTapName& n : kTapQuietNames)
        if (n.op == op)
            return n.name;
    return nullptr;
}

static_assert(LBF_BUFFER_WRITEF64 < 240, "pseudo ids collide with builtin ids");

static uint8_t tap_op_of_name(const char* name)
{
    for (const RoveTapName& n : kTapNames)
        if (strcmp(n.name, name) == 0)
            return n.op;
    return TOP_NONE;
}

// The name of builtin id `op` (a fast call's), or null.
extern "C" const char* rove_envlog_tap_op_name(uint32_t op)
{
    for (const RoveTapName& n : kTapNames)
        if (n.op == op)
            return n.name;
    return nullptr;
}

// Fast-call ids: 1 a light builtin (traced), 0 another (counted).
static uint8_t kTapFastLight[256];
static bool kTapFastInit = false;

static void tap_fast_init()
{
    if (kTapFastInit)
        return;
    for (const RoveTapName& n : kTapNames)
        if (n.op < 240)
            kTapFastLight[n.op] = 1;
    kTapFastInit = true;
}

static inline bool tap_is_bit(uint8_t op)
{
    return (op >= LBF_BIT32_ARSHIFT && op <= LBF_BIT32_RSHIFT) || op == LBF_BIT32_COUNTLZ || op == LBF_BIT32_COUNTRZ || op == LBF_BIT32_BYTESWAP ||
           op == LBF_BIT32_EXTRACTK;
}

static inline bool tap_is_shift(uint8_t op)
{
    return op == LBF_BIT32_ARSHIFT || op == LBF_BIT32_LROTATE || op == LBF_BIT32_LSHIFT || op == LBF_BIT32_RROTATE || op == LBF_BIT32_RSHIFT;
}

static inline bool tap_is_buf_write(uint8_t op)
{
    return op == LBF_BUFFER_WRITEU8 || op == LBF_BUFFER_WRITEU16 || op == LBF_BUFFER_WRITEU32 || op == LBF_BUFFER_WRITEF32 || op == LBF_BUFFER_WRITEF64 ||
           op == TOP_BUF_WRITESTRING || op == TOP_BUF_COPY || op == TOP_BUF_FILL;
}

// ---------------------------------------------------------------------------
// Values.

static inline uint32_t tap_u32(double d)
{
    if (!(d == d) || d >= 9.2e18 || d <= -9.2e18)
        return 0;
    return uint32_t(int64_t(d));
}

// The result of a pure light call, computed from its arguments (false: not
// one of those, or the arguments are not what it takes).
static bool tap_eval(uint8_t op, const TValue* const* a, int n, double* out)
{
    auto num = [&](int i, double* v) -> bool {
        if (i >= n || !ttisnumber(a[i]))
            return false;
        *v = nvalue(a[i]);
        return true;
    };
    double x = 0, y = 0, z = 0, w = 0;
    switch (op)
    {
    case LBF_BIT32_BAND:
    case LBF_BIT32_BOR:
    case LBF_BIT32_BXOR:
    case LBF_BIT32_BTEST:
    {
        uint32_t r = (op == LBF_BIT32_BAND || op == LBF_BIT32_BTEST) ? 0xffffffffu : 0;
        for (int i = 0; i < n; i++)
        {
            if (!num(i, &x))
                return false;
            uint32_t u = tap_u32(x);
            r = op == LBF_BIT32_BOR ? (r | u) : op == LBF_BIT32_BXOR ? (r ^ u) : (r & u);
        }
        *out = op == LBF_BIT32_BTEST ? (r != 0) : double(r);
        return true;
    }
    case LBF_BIT32_BNOT:
        if (!num(0, &x))
            return false;
        *out = double(~tap_u32(x));
        return true;
    case LBF_BIT32_LSHIFT:
    case LBF_BIT32_RSHIFT:
    case LBF_BIT32_ARSHIFT:
    case LBF_BIT32_LROTATE:
    case LBF_BIT32_RROTATE:
    {
        if (!num(0, &x) || !num(1, &y))
            return false;
        uint32_t u = tap_u32(x);
        int s = int(y);
        uint32_t r = 0;
        if (op == LBF_BIT32_LROTATE || op == LBF_BIT32_RROTATE)
        {
            int k = ((op == LBF_BIT32_LROTATE ? s : -s) % 32 + 32) % 32;
            r = k ? (u << k) | (u >> (32 - k)) : u;
        }
        else
        {
            if (op == LBF_BIT32_LSHIFT && s < 0)
            {
                op = LBF_BIT32_RSHIFT;
                s = -s;
            }
            else if (op != LBF_BIT32_LSHIFT && s < 0)
            {
                op = LBF_BIT32_LSHIFT;
                s = -s;
            }
            if (op == LBF_BIT32_LSHIFT)
                r = s >= 32 ? 0 : u << s;
            else if (op == LBF_BIT32_RSHIFT)
                r = s >= 32 ? 0 : u >> s;
            else
                r = s >= 32 ? ((u & 0x80000000u) ? 0xffffffffu : 0) : uint32_t(int32_t(u) >> s);
        }
        *out = double(r);
        return true;
    }
    case LBF_BIT32_EXTRACT:
    {
        if (!num(0, &x) || !num(1, &y))
            return false;
        if (!num(2, &z))
            z = 1;
        int f = int(y), wd = int(z);
        if (f < 0 || wd < 1 || f + wd > 32)
            return false;
        uint32_t m = wd == 32 ? 0xffffffffu : ((1u << wd) - 1);
        *out = double((tap_u32(x) >> f) & m);
        return true;
    }
    case LBF_BIT32_REPLACE:
    {
        if (!num(0, &x) || !num(1, &y) || !num(2, &z))
            return false;
        if (!num(3, &w))
            w = 1;
        int f = int(z), wd = int(w);
        if (f < 0 || wd < 1 || f + wd > 32)
            return false;
        uint32_t m = wd == 32 ? 0xffffffffu : ((1u << wd) - 1);
        *out = double((tap_u32(x) & ~(m << f)) | ((tap_u32(y) & m) << f));
        return true;
    }
    case LBF_BIT32_COUNTLZ:
    case LBF_BIT32_COUNTRZ:
    {
        if (!num(0, &x))
            return false;
        uint32_t u = tap_u32(x);
        // Portable counts (MSVC has no GCC bit builtins); the loops see u != 0.
        int c = 0;
        if (u == 0)
            c = 32;
        else if (op == LBF_BIT32_COUNTLZ)
            for (uint32_t b = 0x80000000u; !(u & b); b >>= 1)
                c++;
        else
            for (uint32_t b = 1u; !(u & b); b <<= 1)
                c++;
        *out = c;
        return true;
    }
    case LBF_BIT32_BYTESWAP:
    {
        if (!num(0, &x))
            return false;
        uint32_t u = tap_u32(x);
        *out = double((u >> 24) | ((u >> 8) & 0xff00u) | ((u << 8) & 0xff0000u) | (u << 24));
        return true;
    }
    case LBF_STRING_BYTE:
    {
        if (n < 1 || !ttisstring(a[0]))
            return false;
        const TString* s = tsvalue(a[0]);
        double i = 1;
        if (n >= 2 && !num(1, &i))
            return false;
        if (n >= 3)
        {
            double j;
            if (!num(2, &j) || j != i)
                return false;
        }
        int64_t k = int64_t(i);
        if (k < 0)
            k += int64_t(s->len) + 1;
        if (k < 1 || k > int64_t(s->len))
            return false;
        *out = double(uint8_t(getstr(s)[k - 1]));
        return true;
    }
    case LBF_STRING_LEN:
        if (n < 1 || !ttisstring(a[0]))
            return false;
        *out = double(tsvalue(a[0])->len);
        return true;
    case LBF_MATH_FLOOR:
        if (!num(0, &x))
            return false;
        *out = floor(x);
        return true;
    case LBF_MATH_ABS:
        if (!num(0, &x))
            return false;
        *out = fabs(x);
        return true;
    case LBF_BUFFER_READI8:
    case LBF_BUFFER_READU8:
    case LBF_BUFFER_READI16:
    case LBF_BUFFER_READU16:
    case LBF_BUFFER_READI32:
    case LBF_BUFFER_READU32:
    case LBF_BUFFER_READF32:
    case LBF_BUFFER_READF64:
    {
        if (n < 2 || !ttisbuffer(a[0]) || !num(1, &x))
            return false;
        const Buffer* b = bufvalue(a[0]);
        int size = (op == LBF_BUFFER_READI8 || op == LBF_BUFFER_READU8) ? 1 : (op == LBF_BUFFER_READI16 || op == LBF_BUFFER_READU16) ? 2 : op == LBF_BUFFER_READF64 ? 8 : 4;
        if (x < 0 || x + size > double(b->len))
            return false;
        const char* p = b->data + size_t(x);
        switch (op)
        {
        case LBF_BUFFER_READI8:
            *out = double(int8_t(p[0]));
            break;
        case LBF_BUFFER_READU8:
            *out = double(uint8_t(p[0]));
            break;
        case LBF_BUFFER_READI16:
        {
            int16_t v;
            memcpy(&v, p, 2);
            *out = v;
            break;
        }
        case LBF_BUFFER_READU16:
        {
            uint16_t v;
            memcpy(&v, p, 2);
            *out = v;
            break;
        }
        case LBF_BUFFER_READI32:
        {
            int32_t v;
            memcpy(&v, p, 4);
            *out = v;
            break;
        }
        case LBF_BUFFER_READU32:
        {
            uint32_t v;
            memcpy(&v, p, 4);
            *out = v;
            break;
        }
        case LBF_BUFFER_READF32:
        {
            float v;
            memcpy(&v, p, 4);
            *out = v;
            break;
        }
        default:
        {
            double v;
            memcpy(&v, p, 8);
            *out = v;
            break;
        }
        }
        return true;
    }
    default:
        return false;
    }
}

static void tap_scalar(RoveTapScalar* s, const TValue* o)
{
    memset(s, 0, sizeof(*s));
    switch (ttype(o))
    {
    case LUA_TNIL:
        break;
    case LUA_TBOOLEAN:
        s->tt = 1;
        s->d = bvalue(o) ? 1 : 0;
        break;
    case LUA_TNUMBER:
        s->tt = 2;
        s->d = nvalue(o);
        break;
    case LUA_TSTRING:
    {
        const TString* ts = tsvalue(o);
        s->tt = 3;
        s->len = ts->len;
        s->slen = uint8_t(ts->len < 16 ? ts->len : 16);
        memcpy(s->s, getstr(ts), s->slen);
        break;
    }
    case LUA_TBUFFER:
    {
        const Buffer* b = bufvalue(o);
        s->tt = 4;
        s->len = b->len;
        s->slen = uint8_t(b->len < 16 ? b->len : 16);
        memcpy(s->s, b->data, s->slen);
        break;
    }
    case LUA_TTABLE:
        s->tt = 5;
        s->len = uint32_t(hvalue(o)->sizearray);
        break;
    default:
        s->tt = 6;
        s->d = double(ttype(o));
        break;
    }
}

// ---------------------------------------------------------------------------
// Sites.

static inline uint64_t tap_key(const void* proto, uint32_t pc, const void* callee)
{
    return (uint64_t(uintptr_t(proto)) * 0x9E3779B97F4A7C15ull) ^ (uint64_t(pc) * 0xC2B2AE3D27D4EB4Full) ^ (uint64_t(uintptr_t(callee)) * 0x165667B19E3779F9ull);
}

static void tap_copy_name(char* dst, const TString* s)
{
    memset(dst, 0, 40);
    if (!s)
        return;
    size_t n = s->len < 39 ? s->len : 39;
    memcpy(dst, getstr(s), n);
}

// The site of (the running proto, pc, callee), made if new (kNone past the cap).
static uint32_t tap_site(RoveEnvlog* E, RoveTap* T, lua_State* L, const Instruction* pc, const void* callee, uint8_t kind, uint8_t op, uint8_t flags,
    const Proto* callee_proto, const TString* method)
{
    Closure* cl = clvalue(L->ci->func);
    Proto* p = cl->l.p;
    uint32_t h = uint32_t((uint64_t(uintptr_t(pc)) * 0x9E3779B97F4A7C15ull ^ uint64_t(uintptr_t(callee)) * 0xC2B2AE3D27D4EB4Full) >> 52) & (kTapCache - 1);
    RoveTapCache& c = T->cache[h];
    if (c.pc == pc && c.callee == callee && c.site < T->sites.size() && T->sites[c.site].proto == p)
        return c.site;
    uint32_t rel = uint32_t(pc - p->code);
    uint64_t key = tap_key(p, rel, callee);
    // Collisions of the 64-bit key are resolved by probing the next keys.
    for (uint64_t k = key;; k = k * 0x9E3779B97F4A7C15ull + 1)
    {
        auto it = T->site_of.find(k);
        if (it == T->site_of.end())
        {
            if (T->sites.size() >= kTapMaxSites)
                return kNone;
            RoveTapSite s;
            memset(&s, 0, sizeof(s));
            s.proto = p;
            s.callee = callee;
            s.pc = rel;
            s.line = luaG_getline(p, int(rel));
            auto ch = E->chunk_of.find(p);
            s.chunk = ch == E->chunk_of.end() ? 0 : ch->second;
            s.kind = kind;
            s.op = op;
            s.flags = flags;
            s.cline = p->linedefined;
            tap_copy_name(s.cname, p->debugname);
            if (callee_proto)
            {
                tap_copy_name(s.fname, callee_proto->debugname);
                s.fline = callee_proto->linedefined;
            }
            else if (method)
                tap_copy_name(s.fname, method);
            for (int i = 0; i < 3; i++)
            {
                s.amin[i] = HUGE_VAL;
                s.amax[i] = -HUGE_VAL;
            }
            T->sites.push_back(s);
            uint32_t id = uint32_t(T->sites.size() - 1);
            T->site_of[k] = id;
            c.pc = pc;
            c.callee = callee;
            c.site = id;
            return id;
        }
        const RoveTapSite& s = T->sites[it->second];
        if (s.proto == p && s.pc == rel && s.callee == callee)
        {
            c.pc = pc;
            c.callee = callee;
            c.site = it->second;
            return it->second;
        }
    }
}

// Per-site stats of a light call past or under its budget.
static inline void tap_stats(RoveTapSite& s, const TValue* const* a, int n)
{
    for (int i = 0; i < n && i < 3; i++)
    {
        if (!ttisnumber(a[i]))
            continue;
        double v = nvalue(a[i]);
        if (v < s.amin[i])
            s.amin[i] = v;
        if (v > s.amax[i])
            s.amax[i] = v;
    }
    if (!tap_is_bit(s.op))
        return;
    if (tap_is_shift(s.op) && n >= 2 && ttisnumber(a[1]))
        s.shifts |= 1u << (tap_u32(nvalue(a[1])) & 31);
    // The 32-bit operands past a byte it uses most (Misra-Gries, 8 counters).
    for (int i = 0; i < n && i < 4; i++)
    {
        if (!ttisnumber(a[i]))
            continue;
        double d = nvalue(a[i]);
        if (d < 256 || d != floor(d) || d > 4294967295.0)
            continue;
        uint32_t v = uint32_t(d);
        int j = 0;
        for (; j < s.nk; j++)
            if (s.kv[j] == v)
                break;
        if (j < s.nk)
            s.kc[j]++;
        else if (s.nk < 8)
        {
            s.kv[s.nk] = v;
            s.kc[s.nk++] = 1;
        }
        else
        {
            int lo = 0;
            for (int q = 0; q < 8; q++)
            {
                if (s.kc[q])
                    s.kc[q]--;
                if (s.kc[q] < s.kc[lo])
                    lo = q;
            }
            if (s.kc[lo] == 0)
            {
                s.kv[lo] = v;
                s.kc[lo] = 1;
            }
        }
    }
}

static void tap_ring(RoveTap* T, RoveTapSite& s, uint32_t tid, const TValue* const* a, int n, bool has_r, double r)
{
    if (!s.ring)
    {
        if (T->nrings >= kTapMaxRings)
            return;
        s.ring = new RoveTapRing[kTapRing]();
        T->nrings++;
    }
    RoveTapRing& g = s.ring[s.ring_head];
    s.ring_head = (s.ring_head + 1) % kTapRing;
    if (s.ring_n < kTapRing)
        s.ring_n++;
    g.n = s.n;
    g.tid = tid;
    int na = n < kTapRingVals - 1 ? n : kTapRingVals - 1;
    g.na = uint8_t(na);
    for (int i = 0; i < na; i++)
        tap_scalar(&g.v[i], a[i]);
    g.nv = uint8_t(na);
    if (has_r)
    {
        RoveTapScalar& v = g.v[g.nv++];
        memset(&v, 0, sizeof(v));
        v.tt = 2;
        v.d = r;
    }
}

// ---------------------------------------------------------------------------
// Buffers.

static RoveTapBuf* tap_buf(RoveTap* T, const Buffer* b, bool make)
{
    for (uint32_t i = 0; i < T->nbufs; i++)
        if (T->bufs[i].b == b)
            return &T->bufs[i];
    if (!make || T->nbufs >= kTapBufs || b->len > (1u << 20))
        return nullptr;
    RoveTapBuf& t = T->bufs[T->nbufs];
    memset(&t, 0, sizeof(t));
    t.b = b;
    t.no = T->nbufs + 1;
    t.last_writer = kNone;
    T->nbufs++;
    // Held for the run: its address names it until the end.
    T->held.push_back(obj2gco(const_cast<Buffer*>(b)));
    return &t;
}

static void tap_snap(RoveEnvlog* E, RoveTap* T, RoveTapBuf* t, uint32_t why)
{
    if (t->nsnap >= 16 || T->snaps.size() >= 2048 || T->snap_pool.size() >= kTapSnapPoolMax)
        return;
    t->nsnap++;
    RoveTapBufSnap s;
    memset(&s, 0, sizeof(s));
    s.buf = uint64_t(uintptr_t(t->b));
    s.writes = t->writes;
    s.t_us = E->last_us;
    s.len = t->b->len;
    uint32_t cap = T->cfg.deep ? 2048 : 512;
    s.nbytes = s.len < cap ? s.len : cap;
    s.site = t->last_writer;
    s.why = why;
    s.bytes0 = uint32_t(T->snap_pool.size());
    s.bufno = t->no;
    T->snap_pool.insert(T->snap_pool.end(), (const uint8_t*)t->b->data, (const uint8_t*)t->b->data + s.nbytes);
    T->snaps.push_back(s);
}

// A light call touches a buffer: writes advance its writing stage.
static inline void tap_buf_call(RoveEnvlog* E, RoveTap* T, uint32_t site, uint8_t op, const TValue* const* a, int n)
{
    if (n < 1 || !ttisbuffer(a[0]))
        return;
    const Buffer* b = bufvalue(a[0]);
    if (tap_is_buf_write(op))
    {
        RoveTapBuf* t = tap_buf(T, b, true);
        if (!t)
            return;
        if (t->last_writer != site)
        {
            if (t->run_len >= 16)
                tap_snap(E, T, t, 1);
            t->last_writer = site;
            t->run_len = 0;
        }
        t->run_len++;
        t->writes++;
    }
    else if (op == TOP_BUF_TOSTRING)
    {
        if (RoveTapBuf* t = tap_buf(T, b, true))
            tap_snap(E, T, t, 2);
    }
}

// ---------------------------------------------------------------------------
// Rows.

static void tap_item(RoveTap* T, const TValue* o, bool snapshot)
{
    RoveTapItem it;
    memset(&it, 0, sizeof(it));
    it.val = uint32_t(T->vals.size());
    T->vals.push_back(*o);
    if (iscollectable(o))
        it.id = uint64_t(uintptr_t(gcvalue(o)));
    if (ttisbuffer(o))
    {
        const Buffer* b = bufvalue(o);
        it.asize = b->len;
        uint32_t cap = T->cfg.buf_head;
        it.nbytes = b->len < cap ? b->len : cap;
        if (T->pool.size() + it.nbytes <= kTapPoolMax)
        {
            it.bytes0 = uint32_t(T->pool.size());
            T->pool.insert(T->pool.end(), (const uint8_t*)b->data, (const uint8_t*)b->data + it.nbytes);
        }
        else
            it.nbytes = 0;
        T->items.push_back(it);
        return;
    }
    if (!ttistable(o) || !snapshot)
    {
        T->items.push_back(it);
        return;
    }
    // A table: its array part now (index 0 first when it has one), raw.
    LuaTable* h = hvalue(o);
    it.asize = uint32_t(h->sizearray);
    size_t at = T->items.size();
    T->items.push_back(it);
    uint32_t cap = T->cfg.snap_elems;
    const TValue* zero = luaH_getnum(h, 0);
    uint32_t sub0 = uint32_t(T->items.size());
    uint32_t subn = 0;
    if (zero && !ttisnil(zero))
    {
        RoveTapItem z;
        memset(&z, 0, sizeof(z));
        z.val = uint32_t(T->vals.size());
        T->vals.push_back(*zero);
        z.asize = 0xffffffffu; // marks index 0
        if (iscollectable(zero))
            z.id = uint64_t(uintptr_t(gcvalue(zero)));
        T->items.push_back(z);
        subn++;
    }
    for (int i = 0; i < h->sizearray && subn < cap; i++)
    {
        const TValue* e = &h->array[i];
        if (ttisnil(e))
            break;
        RoveTapItem s;
        memset(&s, 0, sizeof(s));
        s.val = uint32_t(T->vals.size());
        T->vals.push_back(*e);
        if (iscollectable(e))
            s.id = uint64_t(uintptr_t(gcvalue(e)));
        T->items.push_back(s);
        subn++;
    }
    // Then up to 8 string-keyed fields holding plain values (an object's state: {state = 5381}):
    // a key item (asize 0xfffffffe) followed by its value.
    uint32_t nf = 0;
    for (int i = 0; i < sizenode(h) && i < 64 && nf < 8; i++)
    {
        const LuaNode* nd = gnode(h, i);
        const TValue* v = gval(nd);
        if (ttisnil(v) || nd->key.tt != LUA_TSTRING || !(ttisnumber(v) || ttisstring(v) || ttisboolean(v)))
            continue;
        TValue kv;
        kv.value = nd->key.value;
        memcpy(kv.extra, nd->key.extra, sizeof(kv.extra));
        kv.tt = nd->key.tt;
        if (tsvalue(&kv)->len > 32)
            continue;
        RoveTapItem k;
        memset(&k, 0, sizeof(k));
        k.val = uint32_t(T->vals.size());
        T->vals.push_back(kv);
        k.asize = 0xfffffffeu; // marks a field's key
        T->items.push_back(k);
        RoveTapItem s;
        memset(&s, 0, sizeof(s));
        s.val = uint32_t(T->vals.size());
        T->vals.push_back(*v);
        if (iscollectable(v))
            s.id = uint64_t(uintptr_t(gcvalue(v)));
        T->items.push_back(s);
        subn += 2;
        nf++;
    }
    T->items[at].sub0 = sub0;
    T->items[at].subn = subn;
}

static RoveTapRow* tap_row(RoveEnvlog* E, RoveTap* T, lua_State* L, RoveThread* t, uint32_t site, uint8_t kind, uint8_t flags)
{
    T->rows.emplace_back();
    RoveTapRow* r = &T->rows.back();
    memset(r, 0, sizeof(*r));
    r->id = T->next_row++;
    r->site = site;
    r->parent = t->tap_open.empty() ? kNone : t->tap_open.back();
    r->tid = t->tid;
    r->depth = uint32_t(L->ci - L->base_ci);
    r->kind = kind;
    r->flags = flags;
    r->t_us = now_us(E);
    E->tap_floor = r->t_us + 1;
    r->n = T->sites[site].n;
    r->a0 = uint32_t(T->items.size());
    return r;
}

// Waits for the call's results like a recorded call (no record, no token).
static void tap_wait(RoveEnvlog* E, lua_State* L, RoveThread* t, uint32_t row, const Instruction* expect, StkId ra, int nres, const Instruction* at)
{
    push_pending(E, L, t, REC_CALL, expect, ra, nres, 0, UINT32_MAX, at);
    t->pending.back().trace = row;
}

// A pending of the tap closes (close_pending hands it here).
static void tap_close(RoveEnvlog* E, lua_State* L, RoveThread* t, const RovePending& p, uint32_t status)
{
    RoveTap* T = E->tap;
    if (!T)
        return;
    uint32_t id = p.trace;
    // A script call: the calls after it are no longer inside it.
    for (size_t i = t->tap_open.size(); i-- > 0;)
        if (t->tap_open[i] == id)
        {
            t->tap_open.resize(i);
            break;
        }
    RoveTapRes r;
    r.id = id;
    r.status = status == RES_OK ? TS_OK : status == RES_ERRORED ? TS_ERRORED : status == RES_DROP ? TS_DROP : status == RES_NEVER ? TS_NEVER : TS_LOST;
    r.r0 = uint32_t(T->items.size());
    r.nr = 0;
    r.p0 = 0;
    r.np = 0;
    if (status == RES_OK)
    {
        StkId ra = restorestack(L, p.ra);
        int n = p.nres;
        if (n < 0)
            n = int(L->top - ra);
        if (n > 16)
            n = 16;
        for (int i = 0; i < n; i++)
        {
            tap_item(T, ra + i, true);
            if (ttisbuffer(ra + i))
                if (RoveTapBuf* b = tap_buf(T, bufvalue(ra + i), true))
                    if (b->nsnap == 0)
                        tap_snap(E, T, b, 4);
        }
        r.nr = uint32_t(n);
        // A script call's tables and buffers again: in-place transforms (an AES round on a state
        // buffer, a block encrypted into its table) show what they did to their arguments.
        if (!T->rows.empty() && id >= T->rows.front().id && id - T->rows.front().id < T->rows.size())
        {
            const RoveTapRow& row = T->rows[id - T->rows.front().id];
            if (row.id == id && row.kind == TAP_SCRIPT && row.na > 0)
            {
                r.p0 = uint32_t(T->items.size());
                uint32_t at = row.a0;
                for (uint32_t k = 0; k < row.na && at < T->items.size(); k++)
                {
                    TValue v = T->vals[T->items[at].val];
                    at += 1 + T->items[at].subn;
                    if (ttisbuffer(&v) || ttistable(&v))
                        tap_item(T, &v, true);
                    else
                    {
                        TValue nil;
                        setnilvalue(&nil);
                        tap_item(T, &nil, false);
                    }
                }
                r.np = row.na;
            }
        }
    }
    T->res.push_back(r);
}

// A light call (closure `f`, class FN_LIGHT, op from its entry): kept in full
// under its site's budget, counted (ring, stats) past it.
static uint32_t tap_light(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, const void* callee, uint8_t op, bool namecall, const TString* method,
    const TValue* const* a, int n, bool cut, const Instruction* expect, StkId ra, int nres, uint8_t flags)
{
    RoveTap* T = E->tap;
    if (!T)
        return kNone;
    uint32_t id = tap_site(E, T, L, pc, callee, TAP_LIGHT, op, uint8_t(flags | (namecall ? TAP_F_NAMECALL : 0)), nullptr, method);
    if (id == kNone)
    {
        T->dropped++;
        return kNone;
    }
    RoveTapSite& s = T->sites[id];
    s.n++;
    tap_stats(s, a, n);
    if (op && (tap_is_buf_write(op) || op == TOP_BUF_TOSTRING))
        tap_buf_call(E, T, id, op, a, n);
    bool full = s.full < T->cfg.light_site && T->light_rows < T->cfg.light_total;
    bool sample = !full && (s.n & (s.n - 1)) == 0 && T->samples < T->cfg.light_total / 4 + 256;
    if (!full && !sample)
    {
        double r = 0;
        bool has_r = op && tap_eval(op, a, n, &r);
        tap_ring(T, s, t->tid, a, n, has_r, r);
        return id;
    }
    if (full)
        T->light_rows++;
    else
        T->samples++;
    s.full++;
    RoveTapRow* r = tap_row(E, T, L, t, id, TAP_LIGHT, uint8_t((namecall ? TAP_F_NAMECALL : 0) | flags | (sample ? TAP_F_SAMPLE : 0) | (cut ? TAP_F_CUT : 0)));
    for (int i = 0; i < n; i++)
        tap_item(T, a[i], true);
    r->na = uint32_t(n);
    tap_wait(E, L, t, r->id, expect, ra, nres, pc);
    return id;
}

static const int kTapArgs = 12;

// CALL of a light closure (`e` its entry): ra = the function, then the args
// (a namecall's self first).
static void tap_call_light(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, RoveFnEnt* e, StkId ra, bool namecall, const TString* method)
{
    Instruction insn = *pc;
    int nparams = int(LUAU_INSN_B(insn)) - 1;
    int nresults = int(LUAU_INSN_C(insn)) - 1;
    StkId top = nparams < 0 ? L->top : ra + 1 + nparams;
    const TValue* a[kTapArgs];
    int n = 0;
    for (StkId x = ra + 1; x < top && n < kTapArgs; x++)
        a[n++] = x;
    // The fallback of the fast call just counted (its builtin declined: string.byte(c), a multret
    // use, ...): the CALL is the call, the fast call's count is taken back.
    if (t->tap_fast_call == pc)
    {
        t->tap_fast_call = nullptr;
        RoveTap* T = E->tap;
        if (T && t->tap_fast_site < T->sites.size())
        {
            RoveTapSite& s = T->sites[t->tap_fast_site];
            if (s.n > 0)
                s.n--;
            if (t->tap_fast_full && s.full > 0)
            {
                s.full--;
                if (T->light_rows > 0)
                    T->light_rows--;
            }
        }
    }
    tap_light(E, L, t, pc, gcvalue(ra), e->op, namecall, method, a, n, top - (ra + 1) > kTapArgs, pc + 1, ra, nresults, 0);
}

// A fast call of a light builtin (safe env only: elsewhere the CALL runs).
static void tap_fastcall(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, Proto* p, StkId base)
{
    Instruction insn = pc[0];
    int bfid = LUAU_INSN_A(insn);
    t->tap_fast_call = nullptr;
    if (!clvalue(L->ci->func)->env->safeenv || bfid < 0 || bfid > 255)
        return;
    if (!kTapFastLight[bfid] || E->tap->fast_off[bfid])
    {
        // Not traced (type, typeof, assert, select, ...): counted by id.
        E->tap->fast_quiet[bfid]++;
        return;
    }
    int c = LUAU_INSN_C(insn);
    const Instruction* call = pc + 1 + c;
    if (LUAU_INSN_OP(*call) != LOP_CALL)
        return;
    StkId ra = base + LUAU_INSN_A(*call);
    int nresults = int(LUAU_INSN_C(*call)) - 1;
    const TValue* a[kTapArgs];
    int n = 0;
    TValue kcopy, kcopy2;
    switch (LuauOpcode(LUAU_INSN_OP(insn)))
    {
    case LOP_FASTCALL:
    {
        int nparams = int(LUAU_INSN_B(*call)) - 1;
        if (nparams < 0)
            nparams = int(L->top - ra - 1);
        for (int i = 0; i < nparams && n < kTapArgs; i++)
            a[n++] = ra + 1 + i;
        break;
    }
    case LOP_FASTCALL1:
        a[n++] = base + LUAU_INSN_B(insn);
        break;
    case LOP_FASTCALL2:
        a[n++] = base + LUAU_INSN_B(insn);
        a[n++] = base + pc[1];
        break;
    case LOP_FASTCALL2K:
        a[n++] = base + LUAU_INSN_B(insn);
        if (TValue* kv = kconst(p, pc[1]))
        {
            kcopy = *kv;
            a[n++] = &kcopy;
            // bit32.extract(x, f, w) with constant f/w: the compiler packs them as f | (w - 1) << 5.
            if (bfid == LBF_BIT32_EXTRACTK && ttisnumber(kv))
            {
                int fw = int(nvalue(kv));
                setnvalue(&kcopy, double(fw & 31));
                setnvalue(&kcopy2, double((fw >> 5) + 1));
                a[n++] = &kcopy2;
            }
        }
        break;
    case LOP_FASTCALL3:
        a[n++] = base + LUAU_INSN_B(insn);
        a[n++] = base + LUAU_INSN_AUX_A(pc[1]);
        a[n++] = base + LUAU_INSN_AUX_B(pc[1]);
        break;
    default:
        return;
    }
    uint64_t before = E->tap->light_rows;
    uint32_t site = tap_light(E, L, t, pc, (const void*)(uintptr_t)(bfid + 1), uint8_t(bfid), false, nullptr, a, n, false, call + 1, ra, nresults, TAP_F_FAST);
    // Remembered until the next fast call: when the builtin declines, the CALL right after runs.
    t->tap_fast_call = site == kNone ? nullptr : call;
    t->tap_fast_site = site;
    t->tap_fast_full = E->tap->light_rows != before;
}

// CALL of one of the script's own functions.
static void tap_call_script(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId ra, Closure* f, uint8_t flags = 0)
{
    RoveTap* T = E->tap;
    uint32_t id = tap_site(E, T, L, pc, f->l.p, TAP_SCRIPT, 0, flags, f->l.p, nullptr);
    if (id == kNone)
    {
        T->dropped++;
        return;
    }
    RoveTapSite& s = T->sites[id];
    s.n++;
    bool full = s.full < T->cfg.fn_site && T->fn_rows < T->cfg.fn_total;
    bool sample = !full && (s.n & (s.n - 1)) == 0 && T->samples < T->cfg.fn_total / 4 + 256;
    if (!full && !sample)
        return;
    if (full)
        T->fn_rows++;
    else
        T->samples++;
    s.full++;
    Instruction insn = *pc;
    int nparams = int(LUAU_INSN_B(insn)) - 1;
    int nresults = int(LUAU_INSN_C(insn)) - 1;
    StkId top = nparams < 0 ? L->top : ra + 1 + nparams;
    RoveTapRow* r = tap_row(E, T, L, t, id, TAP_SCRIPT, uint8_t(flags | (sample ? TAP_F_SAMPLE : 0) | (top - (ra + 1) > kTapArgs ? TAP_F_CUT : 0)));
    int n = 0;
    for (StkId x = ra + 1; x < top && n < kTapArgs; x++, n++)
        tap_item(T, x, true);
    r->na = uint32_t(n);
    uint32_t row = r->id;
    tap_wait(E, L, t, row, pc + 1, ra, nresults, pc);
    t->tap_open.push_back(row);
}

// A quiet namecall (self a string or one of the script's tables): a string
// method (light), or the script's own method (traced; still counted as the
// method). True when it needs nothing else.
static bool tap_namecall(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, StkId ra)
{
    if (!ttisfunction(ra))
        return false;
    Closure* f = clvalue(ra);
    if (f->isC)
    {
        RoveFnEnt* e = fn_find(&E->fns, f);
        if (!e || e->cls != FN_LIGHT)
            return false;
        tap_call_light(E, L, t, pc, e, ra, true, t->nc.method);
        return true;
    }
    if (!(f->l.p->execflags & PEF_ROVE_ENVLOG))
        return false;
    RoveFnEnt* e = fn_find(&E->fns, f->l.p);
    if (e && e->cls == FN_ROOT)
        return false;
    tap_call_script(E, L, t, pc, ra, f, TAP_F_NAMECALL);
    return false;
}

// t[k] = v on a plain table, k a number, v a number / string / boolean.
static inline void tap_write(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc, const TValue* target, const TValue* key, const TValue* value)
{
    RoveTap* T = E->tap;
    if (!ttistable(target) || !(ttisnumber(value) || ttisstring(value) || ttisboolean(value)))
        return;
    uint32_t id = tap_site(E, T, L, pc, nullptr, TAP_WRITE, 0, 0, nullptr, nullptr);
    if (id == kNone)
        return;
    RoveTapSite& s = T->sites[id];
    s.n++;
    double k = nvalue(key);
    if (k < s.amin[0])
        s.amin[0] = k;
    if (k > s.amax[0])
        s.amax[0] = k;
    if (ttisnumber(value) && nvalue(value) == k)
        s.eq++;
    if (s.full >= T->cfg.write_site || T->write_rows >= T->cfg.write_total)
        return;
    s.full++;
    T->write_rows++;
    RoveTapRow* r = tap_row(E, T, L, t, id, TAP_WRITE, 0);
    tap_item(T, target, false);
    tap_item(T, key, false);
    tap_item(T, value, false);
    r->na = 3;
    r->status = TS_OK;
}

// The write ops (hooked when writes are on): what tap_write needs.
static inline bool tap_write_op(RoveEnvlog* E, lua_State* L, RoveThread* t, const Instruction* pc)
{
    if (!E->tap || !E->tap->cfg.writes)
        return false;
    Instruction insn = *pc;
    StkId base = L->base;
    LuauOpcode op = LuauOpcode(LUAU_INSN_OP(insn));
    const TValue* target = base + LUAU_INSN_B(insn);
    if (!ttistable(target) || is_watched(E, target))
        return false;
    // A table with a metatable may run a script __newindex: the full hook
    // records that write (rec_setkey / mm_access), so the op is not claimed.
    if (hvalue(target)->metatable)
        return false;
    if (op == LOP_SETTABLE)
    {
        const TValue* key = base + LUAU_INSN_C(insn);
        if (ttisnumber(key))
            tap_write(E, L, t, pc, target, key, base + LUAU_INSN_A(insn));
        return true;
    }
    if (op == LOP_SETTABLEN)
    {
        TValue key;
        setnvalue(&key, double(LUAU_INSN_C(insn) + 1));
        tap_write(E, L, t, pc, target, &key, base + LUAU_INSN_A(insn));
        return true;
    }
    return false;
}

// ---------------------------------------------------------------------------
// Protos: their constants (numbers in code order, long strings).

static void tap_scan_proto(RoveEnvlog* E, Proto* p, uint32_t chunk)
{
    RoveTap* T = E->tap;
    if (!T || T->protos.size() >= 65536 || !T->scanned.insert(p).second)
        return;
    RoveTapProto r;
    memset(&r, 0, sizeof(r));
    r.proto = p;
    r.chunk = chunk;
    r.linedefined = p->linedefined;
    tap_copy_name(r.name, p->debugname);
    r.ints0 = uint32_t(T->ints.size());
    r.strs0 = uint32_t(T->strs.size() / 2);
    auto add = [&](double d) {
        if (d == floor(d) && d >= -2147483648.0 && d <= 4294967295.0 && T->ints.size() < (8u << 20) && r.nints < 262144)
        {
            T->ints.push_back(int64_t(d));
            r.nints++;
        }
    };
    for (int i = 0; i < p->sizecode;)
    {
        Instruction insn = p->code[i];
        LuauOpcode op = LuauOpcode(LUAU_INSN_OP(insn));
        if (op == LOP_LOADN)
            add(double(LUAU_INSN_D(insn)));
        else if (op == LOP_LOADK)
        {
            int k = LUAU_INSN_D(insn);
            if (k >= 0 && k < p->sizek && ttisnumber(&p->k[k]))
                add(nvalue(&p->k[k]));
        }
        else if (op == LOP_LOADKX && i + 1 < p->sizecode)
        {
            uint32_t k = p->code[i + 1];
            if (int(k) < p->sizek && ttisnumber(&p->k[k]))
                add(nvalue(&p->k[k]));
        }
        else if ((op == LOP_ADDK || op == LOP_SUBK || op == LOP_MULK || op == LOP_DIVK || op == LOP_MODK || op == LOP_IDIVK || op == LOP_POWK || op == LOP_ANDK ||
                     op == LOP_ORK) &&
                 int(LUAU_INSN_C(insn)) < p->sizek && ttisnumber(&p->k[LUAU_INSN_C(insn)]))
            add(nvalue(&p->k[LUAU_INSN_C(insn)]));
        else if (op == LOP_FASTCALL2K && i + 1 < p->sizecode)
        {
            uint32_t k = p->code[i + 1];
            if (int(k) < p->sizek && ttisnumber(&p->k[k]))
                add(nvalue(&p->k[k]));
        }
        int len = Luau::getOpLength(op);
        i += len < 1 ? 1 : len;
    }
    for (int i = 0; i < p->sizek; i++)
    {
        const TValue* k = &p->k[i];
        if (!ttisstring(k))
            continue;
        const TString* s = tsvalue(k);
        if (s->len < 8 || s->len > 65536 || T->str_pool.size() + s->len > (8u << 20))
            continue;
        T->strs.push_back(uint32_t(T->str_pool.size()));
        T->strs.push_back(s->len);
        T->str_pool.insert(T->str_pool.end(), (const uint8_t*)getstr(s), (const uint8_t*)getstr(s) + s->len);
        r.nstrs++;
    }
    T->protos.push_back(r);
}

// ---------------------------------------------------------------------------
// The C API (crypto.rs).

extern "C" void rove_envlog_tap_config(lua_State* L, const RoveTapCfg* cfg)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E)
        return;
    tap_fast_init();
    if (!E->tap)
        E->tap = new RoveTap();
    E->tap->cfg = *cfg;
    if (E->tap->cfg.snap_elems > 256)
        E->tap->cfg.snap_elems = 256;
    if (E->tap->cfg.buf_head > 4096)
        E->tap->cfg.buf_head = 4096;
    memset(E->tap->cache, 0xff, sizeof(E->tap->cache));
    for (RoveTapCache& c : E->tap->cache)
        c.pc = nullptr;
    if (cfg->writes)
        rove_envlog_ops[LOP_SETTABLEN] = true;
    // The protos marked before the tap was made.
    for (auto& entry : E->chunk_of)
        tap_scan_proto(E, const_cast<Proto*>(entry.first), entry.second);
}

// A light closure (bit32.bxor, string.byte, ...): `name` its library name.
extern "C" void rove_envlog_light_fn(lua_State* L, int idx, const char* name)
{
    RoveEnvlog* E = envlog_of(L);
    const TValue* o = luaA_toobject(L, idx);
    if (!E || !o || !ttisfunction(o) || !clvalue(o)->isC)
        return;
    RoveFnEnt* e = fn_get(&E->fns, clvalue(o), FN_LIGHT);
    if (e->cls == FN_ROOT || e->cls == FN_FOLD_PLAIN || e->cls == FN_FOLD_PCALL)
        return;
    e->cls = FN_LIGHT;
    e->op = tap_op_of_name(name);
    E->taint.push_back(gcvalue(o));
}

// The run's `quiet` list: a fast call of `name` is counted, not traced.
extern "C" void rove_envlog_tap_quiet(lua_State* L, const char* name)
{
    RoveEnvlog* E = envlog_of(L);
    if (!E || !E->tap)
        return;
    uint8_t op = tap_op_of_name(name);
    if (op && op < 240)
        E->tap->fast_off[op] = 1;
}

struct RoveTapDrain // mirrored
{
    const RoveTapRow* rows;
    size_t nrows;
    const RoveTapRes* res;
    size_t nres;
    const RoveTapItem* items;
    size_t nitems;
    const uint8_t* pool;
    size_t npool;
    size_t nvals;
    uint64_t dropped;
};

extern "C" void rove_envlog_tap_drain(lua_State* L, RoveTapDrain* out)
{
    memset(out, 0, sizeof(*out));
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->tap)
        return;
    RoveTap* T = E->tap;
    out->rows = T->rows.data();
    out->nrows = T->rows.size();
    out->res = T->res.data();
    out->nres = T->res.size();
    out->items = T->items.data();
    out->nitems = T->items.size();
    out->pool = T->pool.data();
    out->npool = T->pool.size();
    out->nvals = T->vals.size();
    out->dropped = T->dropped;
}

extern "C" int rove_envlog_tap_push(lua_State* L, size_t from, size_t n)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->tap || from + n > E->tap->vals.size() || !lua_checkstack(L, int(n)))
        return 0;
    for (size_t i = 0; i < n; i++)
        luaA_pushvalue(L, &E->tap->vals[from + i]);
    return 1;
}

extern "C" void rove_envlog_tap_clear(lua_State* L)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->tap)
        return;
    RoveTap* T = E->tap;
    T->rows.clear();
    T->res.clear();
    T->items.clear();
    T->vals.clear();
    T->pool.clear();
    if (T->vals.capacity() > 65536)
        T->vals.shrink_to_fit();
    if (T->items.capacity() > 65536)
        T->items.shrink_to_fit();
    if (T->pool.capacity() > (1u << 20))
        T->pool.shrink_to_fit();
}

// The end of the run: every tracked buffer's bytes once more, then the sites,
// snapshots and constants for `fn`s.
extern "C" void rove_envlog_tap_finish(lua_State* L)
{
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->tap)
        return;
    RoveTap* T = E->tap;
    for (uint32_t i = 0; i < T->nbufs; i++)
        if (T->bufs[i].writes > 0)
        {
            T->bufs[i].nsnap = T->bufs[i].nsnap > 15 ? 15 : T->bufs[i].nsnap;
            tap_snap(E, T, &T->bufs[i], 3);
        }
}

struct RoveTapAll // mirrored
{
    const RoveTapSite* sites;
    size_t nsites;
    const RoveTapBufSnap* snaps;
    size_t nsnaps;
    const uint8_t* snap_pool;
    size_t nsnap_pool;
    const RoveTapProto* protos;
    size_t nprotos;
    const int64_t* ints;
    size_t nints;
    const uint32_t* strs;
    size_t nstrs; // pairs
    const uint8_t* str_pool;
    size_t nstr_pool;
    uint64_t light_rows;
    uint64_t fn_rows;
    uint64_t samples;
    uint64_t dropped;
    const uint64_t* fast_quiet; // [256] fast calls of untraced builtins, by id
};

extern "C" void rove_envlog_tap_all(lua_State* L, RoveTapAll* out)
{
    memset(out, 0, sizeof(*out));
    RoveEnvlog* E = L->global->rovepins;
    if (!E || !E->tap)
        return;
    RoveTap* T = E->tap;
    out->sites = T->sites.data();
    out->nsites = T->sites.size();
    out->snaps = T->snaps.data();
    out->nsnaps = T->snaps.size();
    out->snap_pool = T->snap_pool.data();
    out->nsnap_pool = T->snap_pool.size();
    out->protos = T->protos.data();
    out->nprotos = T->protos.size();
    out->ints = T->ints.data();
    out->nints = T->ints.size();
    out->strs = T->strs.data();
    out->nstrs = T->strs.size() / 2;
    out->str_pool = T->str_pool.data();
    out->nstr_pool = T->str_pool.size();
    out->light_rows = T->light_rows;
    out->fn_rows = T->fn_rows;
    out->samples = T->samples;
    out->dropped = T->dropped;
    out->fast_quiet = T->fast_quiet;
}

static void tap_mark(RoveEnvlog* E, global_State* g, void (*mark)(global_State*, GCObject*))
{
    RoveTap* T = E->tap;
    if (!T)
        return;
    for (const TValue& v : T->vals)
        if (iscollectable(&v))
            mark(g, gcvalue(&v));
    for (GCObject* o : T->held)
        mark(g, o);
}

static void tap_free(RoveEnvlog* E)
{
    RoveTap* T = E->tap;
    if (!T)
        return;
    for (RoveTapSite& s : T->sites)
        delete[] s.ring;
    delete T;
    E->tap = nullptr;
    rove_envlog_ops[LOP_SETTABLEN] = false;
}
