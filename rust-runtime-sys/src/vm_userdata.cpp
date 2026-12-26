// What a host userdata is, on the pinned local Luau VM.
//
// The binding (mlua) told its userdata types apart by their metatables, but a
// script with setrawmetatable can put a datatype's metatable on anything: a
// table, a newproxy, another datatype's userdata, or every number, string or
// light userdata at once (lua_setmetatable on those sets the type's global
// metatable). The datatype's own metamethods then took that value for one of
// theirs and read its memory as such: a crash, or worse.
//
// So every userdata the binding makes (an inline destructor userdata) keeps,
// in the pointer-sized slot just before Luau's destructor pointer, the
// metatable it was made with: its type, like the tag of a Roblox userdata.
// Nothing a script can do writes that slot, a metatable put on the value
// later does not change it, and a destructed userdata (mlua retags it to 1)
// has no type any more.
#include "lua.h"
#include "lapi.h"
#include "lgc.h"
#include "lstate.h"
#include "lobject.h"
#include "ltable.h"
#include "ltm.h"
#include "vm_userdata.h"
#include <cstring>

using rove_userdata::kStampFromEnd;
using rove_userdata::type_of;

namespace {
// Gives the userdata `u` the metatable `metatable` as its metatable and its
// type. A userdata too short for a stamp only gets the metatable.
void set_type(lua_State* L, Udata* u, LuaTable* metatable) {
    u->metatable = metatable;
    luaC_objbarrier(L, u, metatable);
    if (u->tag == UTAG_IDTOR && u->len >= rove_userdata::kBindingMinLen)
        std::memcpy(u->data + u->len - kStampFromEnd, &metatable, sizeof(metatable));
}
} // namespace

// lua_setmetatable for a userdata the binding has just made, recording the
// metatable as its type too: pops the table on top of the stack and sets it
// on the userdata just below it.
extern "C" void rove_userdata_settype(lua_State* L) {
    const TValue* o = L->top - 2;
    if (!ttisuserdata(o) || !ttistable(L->top - 1)) {
        lua_setmetatable(L, -2);
        return;
    }
    set_type(L, uvalue(o), hvalue(L->top - 1));
    L->top--;
}

// A new userdata of `size` bytes (the value, then its stamp) with the inline
// destructor `dtor` and the metatable at `metatable` (a stack or upvalue
// index, read before the push) as its metatable and type, on top of the
// stack; returns its data, for the value. One call for the host's native
// constructors (rove_fast.rs push_new), which make values at every step.
extern "C" void* rove_userdata_new(lua_State* L, size_t size, lua_Destructor dtor, int metatable) {
    const TValue* mt = luaA_toobject(L, metatable);
    LuaTable* type = mt != nullptr && ttistable(mt) ? hvalue(mt) : nullptr;
    void* data = lua_newuserdatadtor(L, size, dtor);
    Udata* u = uvalue(L->top - 1);
    if (type != nullptr) {
        set_type(L, u, type);
    } else if (u->len >= rove_userdata::kBindingMinLen) {
        std::memset(u->data + u->len - kStampFromEnd, 0, sizeof(void*));
    }
    return data;
}

// The metatable the binding made the userdata with, whatever metatable it
// has now; NULL for any other value. One call, no stack use: the binding's
// type check of every value it reads as one of its types.
extern "C" const void* rove_userdata_type_metatable(lua_State* L, int index) {
    return type_of(luaA_toobject(L, index));
}

// Whether the value at `index` is a userdata made with the table at
// `metatable` (both stack or upvalue indices): the native front ends' test
// of their operands, in one call.
extern "C" int rove_userdata_is(lua_State* L, int index, int metatable) {
    const LuaTable* type = type_of(luaA_toobject(L, index));
    const TValue* mt = luaA_toobject(L, metatable);
    return type != nullptr && mt != nullptr && ttistable(mt) && hvalue(mt) == type;
}

// The same, only while that is still the userdata's metatable.
extern "C" const void* rove_userdata_own_metatable(lua_State* L, int index) {
    const TValue* o = luaA_toobject(L, index);
    const LuaTable* type = type_of(o);
    return type != nullptr && type == uvalue(o)->metatable ? type : nullptr;
}

// What a value is, for argument errors: its typeof, as Luau's luaL_typename
// and the host's own checks (luau_typeof) name it ("table", "number",
// "Color3", "Vector3" for a vector). A userdata goes by the __type of the
// metatable it has now, so a value a script gave CFrame's metatable is a
// "CFrame" that is no CFrame, and a newproxy is a "userdata" whatever its
// metatable. The string lives as long as the VM; copy it before running
// anything.
extern "C" const char* rove_value_typename(lua_State* L, int index, size_t* len) {
    const TValue* o = luaA_toobject(L, index);
    if (o == nullptr || ttisvector(o)) {
        const char* name = o == nullptr ? "no value" : "Vector3";
        *len = std::strlen(name);
        return name;
    }
    const TString* name = luaT_objtypenamestr(L, o);
    *len = name->len;
    return getstr(name);
}
