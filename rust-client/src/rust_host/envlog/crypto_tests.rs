//! envcrypto: the data trace end to end (a real Session, the owner's scripts).
use crate::envlog::model::*;
use crate::rust_host::session::Session;
use serde_json::{json, Value as Json};

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session() -> Session {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"}
        ]}}));
    session
}

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn run(source: &str, extra: Json) -> (EnvLog, String) {
    let mut s = session();
    let id = format!("c{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let mut options = json!({"run": id, "script_name": "test.lua", "mode": "sandbox", "idle_seconds": 600});
    if let (Json::Object(o), Json::Object(e)) = (&mut options, extra) {
        o.extend(e);
    }
    let reply = command(&mut s, json!({"op":"execute","source":source,"timeout_ms":2000,"resume_across_frames":true,"envlog":options}));
    assert_eq!(reply["ok"], true, "{reply}");
    for _ in 0..3 {
        command(&mut s, json!({"op":"poll"}));
    }
    let lua = s.test_lua().expect("vm");
    super::stop(lua, "stopped");
    let log = super::finished_log(&id).expect("finished log");
    let text = crate::envlog::render(&log, &crate::envlog::LuaOptions::default()).text;
    // ROVE_ENVCRYPTO_OUT=<dir>: keep each test's .lua and .txt there.
    if let Ok(dir) = std::env::var("ROVE_ENVCRYPTO_OUT") {
        let _ = std::fs::write(format!("{dir}/{id}.lua"), &text);
        let _ = std::fs::write(format!("{dir}/{id}.txt"), crate::envlog::text_out::render(&log));
    }
    (log, text)
}

const OWNER: &str = r#"
local plaintext = "hi"
local key = "rove"

local function encrypt(input, secret)
    local result = {}

    for i = 1, #input do
        local byte = string.byte(input, i)
        local keyByte = string.byte(secret, ((i - 1) % #secret) + 1)

        local encrypted = bit32.bxor(byte, keyByte)
        result[i] = string.char(encrypted)
    end

    return table.concat(result)
end

local function toHex(input)
    local result = {}

    for i = 1, #input do
        result[i] = string.format("%02x", string.byte(input, i))
    end

    return table.concat(result)
end

local ciphertext = encrypt(plaintext, key)
local encoded = toHex(ciphertext)
local decrypted = encrypt(ciphertext, key)

print("Original:", plaintext)
print("Key:", key)
print("Encrypted:", encoded)
print("Decrypted:", decrypted)
print("Success:", decrypted == plaintext)
"#;

fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

#[test]
fn c1_owner_xor_shows_every_call_with_values() {
    let (log, text) = run(OWNER, json!({}));
    let c = log.crypto.as_deref().expect("crypto report");
    let n = |name: &str| c.sites.iter().filter(|s| s.name == name).map(|s| s.n).sum::<u64>();
    assert_eq!(n("string.byte"), 10, "{text}");
    assert_eq!(n("bit32.bxor"), 4, "{text}");
    assert_eq!(n("string.char"), 4, "{text}");
    assert_eq!(n("string.format"), 2, "{text}");
    assert_eq!(n("table.concat"), 3, "{text}");
    assert_eq!(n("encrypt"), 2, "{text}");
    assert_eq!(n("toHex"), 1, "{text}");
    assert!(text.contains(r#"string.byte("hi", 1) -- L9 --> 104"#), "{text}");
    assert!(text.contains(r#"string.byte("rove", 1) -- L10 --> 114"#), "{text}");
    assert!(text.contains(r#"bit32.bxor(104, 114) -- L12 --> 26"#), "{text}");
    assert!(text.contains(r#"bit32.bxor(105, 111) -- L12 --> 6"#), "{text}");
    assert!(text.contains(r#"string.char(26) -- L13 --> "\x1A""#), "{text}");
    assert!(text.contains(r#"string.format("%02x", 26) -- L23 --> "1a""#), "{text}");
    assert!(text.contains(r#"encrypt("hi", "rove") -- L29"#), "{text}");
    assert!(text.contains(r#"--> "\x1A\x06""#), "{text}");
    assert!(text.contains(r#"toHex("\x1A\x06") -- L30"#) && text.contains(r#"--> "1a06""#), "{text}");
    assert!(text.contains("-- ===== crypto ====="), "{text}");
    assert!(text.contains("algorithm: repeating-key XOR"), "{text}");
    assert!(text.contains(r#"key: "rove""#), "{text}");
    assert_eq!(count(&text, "print("), 5, "{text}");
    // The trace comes before the prints (it ran first).
    assert!(text.find("encrypt(\"hi\"").unwrap() < text.find("print(\"Original:\"").unwrap(), "{text}");
    // The summary: an optional "crypto" field, the rest as before.
    let sum = super::summary(&log);
    assert!(sum["crypto"]["algorithms"].as_array().unwrap().iter().any(|a| a == "repeating-key XOR"), "{sum}");
    let mut plain = log.clone();
    plain.crypto = None;
    let base = super::summary(&plain);
    assert!(base.get("crypto").is_none());
    let mut without = sum.clone();
    without.as_object_mut().unwrap().remove("crypto");
    assert_eq!(without, base);
    // bit32.bxor is not "quiet" any more.
    assert!(!text.contains("Quiet calls (counted, not shown): table.concat x3, string.format x2"), "{text}");
}

#[test]
fn c2_hot_loops_count_past_the_budget() {
    let src = "local x = 0 for i = 1, 20000 do x = bit32.bxor(x, bit32.lrotate(i, 7)) end local b = buffer.create(64) for i = 0, 63 do buffer.writeu8(b, i, i * 3 % 256) end for i = 0, 63 do x = x + buffer.readu8(b, i) end print(x)";
    let (log, text) = run(src, json!({}));
    let c = log.crypto.as_deref().expect("crypto report");
    let bx = c.sites.iter().find(|s| s.name == "bit32.bxor").expect("bxor site");
    assert_eq!(bx.n, 20000, "{text}");
    assert!(bx.full <= 64, "{}", bx.full);
    assert!(!bx.ring.is_empty());
    let last = bx.ring.last().unwrap();
    assert_eq!(last.n, 20000);
    assert!(last.ret.is_some(), "{last:?}");
    let rot = c.sites.iter().find(|s| s.name == "bit32.lrotate").expect("lrotate site");
    assert_eq!(rot.shifts, vec![7]);
    assert!(text.contains("budget of this line reached"), "{text}");
    assert!(text.contains("busy lines"), "{text}");
    assert!(!c.buffers.is_empty(), "{:?}", c.buffers);
    assert!(text.contains("buffer #1"), "{text}");
}

#[test]
fn c3_deep_mode_and_quiet_overrides() {
    let src = "local t = {} for i = 1, 100 do t[#t + 1] = string.char(65 + i % 26) end print(table.concat(t))";
    let (log, _) = run(src, json!({"trace":"deep"}));
    let c = log.crypto.as_deref().unwrap();
    assert_eq!(c.trace, "deep");
    let ch = c.sites.iter().find(|s| s.name == "string.char").unwrap();
    assert_eq!(ch.full, 100);
    let (log, text) = run(src, json!({"quiet":["string.char"]}));
    let c = log.crypto.as_deref().unwrap();
    assert!(c.sites.iter().all(|s| s.name != "string.char"), "{text}");
}

#[test]
fn c4_rc4_and_sha256_by_function() {
    let src = r#"
local function rc4(key, data)
	local S = {}
	for i = 0, 255 do S[i] = i end
	local j = 0
	for i = 0, 255 do
		j = (j + S[i] + string.byte(key, i % #key + 1)) % 256
		S[i], S[j] = S[j], S[i]
	end
	local i = 0
	j = 0
	local out = {}
	for n = 1, #data do
		i = (i + 1) % 256
		j = (j + S[i]) % 256
		S[i], S[j] = S[j], S[i]
		local K = S[(S[i] + S[j]) % 256]
		out[n] = string.char(bit32.bxor(string.byte(data, n), K))
	end
	return table.concat(out)
end
local function hex(s) return (s:gsub(".", function(c) return string.format("%02X", string.byte(c)) end)) end
local c = rc4("Key", "Plaintext")
setclipboard(hex(c))
"#;
    let (log, text) = run(src, json!({}));
    let c = log.crypto.as_deref().unwrap();
    assert!(c.findings.iter().any(|f| f.algorithm == "RC4" && f.verified && f.material.iter().any(|m| m.contains("\"Key\""))), "{text}");
    assert!(text.contains("data lineage"), "{text}");
}

#[test]
fn c5_review_fixes_values_in_place_fields_fallbacks_ascii85() {
    let src = r#"
local Gen = {}
Gen.__index = Gen
local function new(seed) return setmetatable({ state = seed }, Gen) end
function Gen:next()
	self.state = (self.state * 1664525 + 1013904223) % 4294967296
	return bit32.extract(self.state, 24, 8)
end
local function scramble(st, g)
	for i = 0, buffer.len(st) - 1 do buffer.writeu8(st, i, bit32.bxor(buffer.readu8(st, i), g:next())) end
end
local st = buffer.fromstring("sixteen byte blk")
scramble(st, new(7))
local s = "abc"
local h = (s:gsub(".", function(c) return string.format("%02x", string.byte(c)) end))
local function enc85(data)
	local parts = {}
	for i = 1, #data, 4 do
		local b1, b2, b3, b4 = string.byte(data, i, i + 3)
		local n = ((b1 * 256 + b2) * 256 + b3) * 256 + b4
		local d = {}
		for j = 5, 1, -1 do d[j] = string.char(n % 85 + 33) n = n // 85 end
		parts[#parts + 1] = table.concat(d)
	end
	return "<~" .. table.concat(parts) .. "~>"
end
print(h, enc85("Rove says hi!..."))
"#;
    let (log, text) = run(src, json!({}));
    let c = log.crypto.as_deref().unwrap();
    // bit32.extract(x, 24, 8) with constant field/width: both arguments, not the packed constant.
    assert!(text.contains("bit32.extract(") && text.contains(", 24, 8) -- L7 --> "), "{text}");
    // A table's string-keyed state is shown.
    assert!(text.contains("{state = 7}"), "{text}");
    // An in-place transform shows its argument after the call.
    let sc = c.calls.iter().find(|x| x.kind == crate::envlog::crypto::TraceKind::Script && c.sites[x.site as usize].name == "scramble").expect("scramble call");
    assert!(sc.after.iter().any(|(k, v)| *k == 0 && matches!(v, crate::envlog::crypto::TVal::Buf { .. })), "{text}");
    assert!(text.contains("argument 1 after the call: buffer[16]("), "{text}");
    // string.byte(c) declines the fast path (one argument): counted once, no fallback rows.
    let bytes: u64 = c.sites.iter().filter(|s| s.name == "string.byte" && s.line == 15).map(|s| s.n).sum();
    assert_eq!(bytes, 3, "{text}");
    assert!(!text.contains("(fallback)"), "{text}");
    assert!(c.findings.iter().any(|f| f.algorithm == "Ascii85" && f.verified), "{text}");
    assert!(c.findings.iter().any(|f| f.algorithm == "LCG (Numerical Recipes)"), "{text}");
    assert!(c.findings.iter().any(|f| f.algorithm == "unknown algorithm" && f.evidence.iter().any(|e| e.contains("scramble()"))), "{text}");
}
