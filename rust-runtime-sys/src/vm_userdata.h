// What a host userdata is (see vm_userdata.cpp), for the native metamethods.
#pragma once

#include "lobject.h"
#include "ludata.h"
#include <cstring>

namespace rove_userdata {
// The stamp's offset from the end of the data (Luau's destructor pointer is
// the last slot). The binding allocates this slot after its value.
constexpr int kStampFromEnd = int(2 * sizeof(void*));
// The smallest binding userdata: a value of at least a pointer (the binding
// asserts that), the stamp and the destructor. The only other inline
// destructor userdata in the VM, the compiled-chunk holder of mlua-sys'
// luaL_loadbufferx (one pointer), is shorter, so it is never taken for one.
constexpr int kBindingMinLen = int(3 * sizeof(void*));

// A userdata the binding made (one with an inline destructor and room for a
// value and a stamp), or NULL.
inline Udata* binding_userdata(const TValue* o) {
    if (o == nullptr || !ttisuserdata(o)) return nullptr;
    Udata* u = uvalue(o);
    if (u->tag != UTAG_IDTOR || u->len < kBindingMinLen) return nullptr;
    return u;
}

// The metatable the binding made the value with (its type), or NULL.
inline LuaTable* type_of(const TValue* o) {
    const Udata* u = binding_userdata(o);
    if (u == nullptr) return nullptr;
    LuaTable* stamp;
    std::memcpy(&stamp, u->data + u->len - kStampFromEnd, sizeof(stamp));
    return stamp;
}
} // namespace rove_userdata

// What a value is, for argument errors ("table", "userdata", "Color3", ...;
// vm_userdata.cpp).
extern "C" const char* rove_value_typename(lua_State* L, int index, size_t* len);
