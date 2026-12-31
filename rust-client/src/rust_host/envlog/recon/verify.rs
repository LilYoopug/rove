//! Runs a reconstruction in a fresh Luau VM of its own (the standard safe
//! libraries only: no game, no network, no files, no executor functions),
//! with a memory cap and a deadline, and reads back what each replayed call
//! gave.
use std::time::{Duration, Instant};

use mlua::{Lua, Value, VmState};

/// Per replayed call: matched, and a short text of what it gave.
pub struct CallCheck {
    pub ok: bool,
    pub got: String,
}

/// The deep comparison the replays use (the log's asserts too).
pub const SAME: &str = r#"local function __same(a, b, depth)
	depth = depth or 0
	if a == b then return true end
	if type(a) == "number" and type(b) == "number" then return a ~= a and b ~= b end
	if type(a) ~= "table" or type(b) ~= "table" or depth > 8 then return false end
	for k, v in pairs(a) do if not __same(v, b[k], depth + 1) then return false end end
	for k, v in pairs(b) do if a[k] == nil and v ~= nil then return false end end
	return true
end"#;

pub const PRELUDE: &str = r#"local function __same(a, b, depth)
	depth = depth or 0
	if a == b then return true end
	if type(a) == "number" and type(b) == "number" then return a ~= a and b ~= b end
	if type(a) ~= "table" or type(b) ~= "table" or depth > 8 then return false end
	for k, v in pairs(a) do if not __same(v, b[k], depth + 1) then return false end end
	for k, v in pairs(b) do if a[k] == nil and v ~= nil then return false end end
	return true
end
local function __show(v)
	if type(v) == "string" then
		local h = {}
		for i = 1, math.min(#v, 24) do h[i] = string.format("%02X", string.byte(v, i)) end
		return "\"" .. table.concat(h) .. (#v > 24 and "..." or "") .. "\" (" .. #v .. " bytes)"
	end
	return tostring(v)
end"#;

pub fn run(program: &str, timeout: Duration) -> Result<Vec<CallCheck>, String> {
    let lua = Lua::new();
    let _ = lua.set_memory_limit(256 << 20);
    let deadline = Instant::now() + timeout;
    lua.set_interrupt(move |_| {
        if Instant::now() > deadline {
            Err(mlua::Error::RuntimeError("reconstruction check: time limit".into()))
        } else {
            Ok(VmState::Continue)
        }
    });
    let v: Value = lua.load(program).set_name("=reconstruction").eval().map_err(|e| short(&e.to_string()))?;
    let Value::Table(t) = v else { return Err("the check returned no results".into()) };
    let mut out = Vec::new();
    for pair in t.sequence_values::<mlua::Table>() {
        let r = pair.map_err(|e| short(&e.to_string()))?;
        let ok: bool = r.get(1).unwrap_or(false);
        let got: String = r.get::<Option<String>>(2).ok().flatten().unwrap_or_default();
        out.push(CallCheck { ok, got });
    }
    Ok(out)
}

fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or("").to_string();
    if s.len() > 200 { format!("{}...", &s[..200]) } else { s }
}
