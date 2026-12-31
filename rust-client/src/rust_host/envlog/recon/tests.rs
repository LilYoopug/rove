//! envrecon end to end: scripts through a real Session, the reconstruction read back.
use crate::envlog::model::*;
use crate::rust_host::session::Session;
use serde_json::{json, Value as Json};

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session() -> Session {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":256,"snapshot":{
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"}
        ]}}));
    session
}

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub(crate) fn run(source: &str, extra: Json) -> (EnvLog, String) {
    let mut s = session();
    let id = format!("r{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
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
    super::super::stop(lua, "stopped");
    let log = super::super::finished_log(&id).expect("finished log");
    let text = crate::envlog::render(&log, &crate::envlog::LuaOptions::default()).text;
    (log, text)
}

fn recon_text(log: &EnvLog) -> String {
    let mut o = String::new();
    if let Some(c) = &log.crypto {
        if let Some(n) = &c.recon_note {
            o.push_str(n);
            o.push('\n');
        }
        for a in &c.recon {
            o.push_str(&format!("== {} ({}: {})\n", a.name, a.status, a.detail));
            for s in &a.structure {
                o.push_str(&format!("structure: {s}\n"));
            }
            for n in &a.notes {
                o.push_str(&format!("{n}\n"));
            }
            for l in &a.code {
                o.push_str(l);
                o.push('\n');
            }
        }
    }
    o
}

const FEISTEL: &str = r#"
local keys = {
    math.random(0, 65535),
    math.random(0, 65535),
    math.random(0, 65535)
}

local function mix(value, round)
    local k = keys[((round - 1) % #keys) + 1]

    local x = (value * 197 + k + round * 313) % 65536
    x = bit32.bxor(x, bit32.rshift(x, 5))
    x = bit32.bxor(x, bit32.lshift(x, 3))

    return x % 256
end

local function encrypt(left, right)
    for round = 1, 12 do
        left, right = right, bit32.bxor(left, mix(right, round))
    end

    return string.char(left, right)
end

local encrypted = encrypt(13 * 8, 7 * 15)

local output = {}

for i = 1, #encrypted do
    output[i] = string.format("%02X", string.byte(encrypted, i))
end

print("Ciphertext:", table.concat(output))
"#;

#[test]
fn feistel_owner_test() {
    let (log, text) = run(FEISTEL, json!({}));
    let r = recon_text(&log);
    eprintln!("{r}");
    let c = log.crypto.as_ref().expect("crypto");
    let a = c.recon.iter().find(|a| a.name == "encrypt").expect("encrypt rebuilt");
    assert_eq!(a.status, "verified", "{r}");
    assert!(a.structure.iter().any(|s| s.contains("Feistel network, 12 rounds, 8-bit halves")), "{r}");
    assert!(text.contains("reconstructed algorithm"), "{text}");
    // A verified block checks itself silently: asserts, no prints (the log's own prints stay as they were).
    assert!(a.code.iter().any(|l| l.contains("assert(__same(table.pack(encrypt(")), "{r}");
    assert!(!a.code.iter().any(|l| l.contains("print(")), "{r}");
    assert!(a.notes.iter().any(|n| n.contains("recovers the inputs")), "{r}");
    assert!(mlua::chunk::Compiler::new().compile(text.as_bytes()).is_ok(), "{text}");
}

/// ROVE_RECON_FILES=a.luau:b.luau ROVE_RECON_OUT=dir: each file's log and reconstruction.
#[test]
fn recon_files() {
    let Ok(files) = std::env::var("ROVE_RECON_FILES") else { return };
    let out = std::env::var("ROVE_RECON_OUT").unwrap_or_else(|_| "/tmp".into());
    for f in files.split(':').filter(|s| !s.is_empty()) {
        let src = std::fs::read_to_string(f).unwrap();
        let t = std::time::Instant::now();
        let (log, text) = run(&src, json!({}));
        let base = std::path::Path::new(f).file_stem().unwrap().to_string_lossy().to_string();
        let r = recon_text(&log);
        let _ = std::fs::write(format!("{out}/{base}.lua"), &text);
        let _ = std::fs::write(format!("{out}/{base}.recon"), &r);
        let st: Vec<String> = log.crypto.as_ref().map(|c| c.recon.iter().map(|a| format!("{}={}", a.name, a.status)).collect()).unwrap_or_default();
        eprintln!("RECON {base} {:?} {} ms", st, t.elapsed().as_millis());
    }
}

/// A branch seen only one way: the reconstruction replays the recorded call but is never "verified".
#[test]
fn one_way_branch_is_partial() {
    let src = r#"
local function enc(s, key)
	local out = {}
	for i = 1, #s do
		local b = string.byte(s, i)
		if b >= 0x60 then b = (b * 3 + key) % 256 else b = bit32.bxor(b, key) end
		out[i] = string.char(b)
	end
	return table.concat(out)
end
print(#enc("abcdefgh", 77))
"#;
    let (log, _) = run(src, json!({}));
    let r = recon_text(&log);
    let c = log.crypto.as_ref().expect("crypto");
    let a = c.recon.iter().find(|a| a.name == "enc").expect("enc rebuilt");
    assert_eq!(a.status, "partial", "{r}");
    assert!(a.notes.iter().any(|n| n.contains("only one way")), "{r}");
}

/// One line, method calls through function values, an RC4 inside: verified, named RC4.
#[test]
fn rc4_one_line_verified() {
    let src = "local T={byte=string.byte,char=string.char,x=bit32.bxor} local function rc4(key, data) local S = {} for i = 0, 255 do S[i] = i end local j = 0 for i = 0, 255 do j = (j + S[i] + T.byte(key, i % #key + 1)) % 256 S[i], S[j] = S[j], S[i] end local i, out = 0, {} j = 0 for n = 1, #data do i = (i + 1) % 256 j = (j + S[i]) % 256 S[i], S[j] = S[j], S[i] out[n] = T.char(T.x(T.byte(data, n), S[(S[i] + S[j]) % 256])) end return table.concat(out) end print(#rc4(\"Key\", \"Plaintext\"))";
    let (log, _) = run(src, json!({}));
    let r = recon_text(&log);
    let c = log.crypto.as_ref().expect("crypto");
    let a = c.recon.iter().find(|a| a.name == "rc4").expect("rc4 rebuilt");
    assert_eq!(a.status, "verified", "{r}");
    assert!(a.structure.iter().any(|s| s.contains("RC4") && s.contains("KSA") && s.contains("PRGA")), "{r}");
}

/// The check itself: a program that gives something else is not a match.
#[test]
fn verify_detects_a_mismatch() {
    let prog = format!("{}\nlocal __R = {{}}\n__R[1] = {{__same(1 + 1, 2), \"ok\"}}\n__R[2] = {{__same({{1, 2}}, {{1, 3}}), \"no\"}}\nreturn __R", super::verify::PRELUDE);
    let r = super::verify::run(&prog, std::time::Duration::from_secs(2)).unwrap();
    assert!(r[0].ok && !r[1].ok);
    // Endless loops end at the deadline.
    let e = super::verify::run("while true do end", std::time::Duration::from_millis(200));
    assert!(e.is_err());
}

/// Off: no trace, no reconstruction.
#[test]
fn recon_off() {
    let (log, text) = run(FEISTEL, json!({"recon": "off"}));
    assert!(!text.contains("reconstructed algorithm"));
    assert!(log.crypto.as_ref().is_none_or(|c| c.recon.is_empty()));
}
