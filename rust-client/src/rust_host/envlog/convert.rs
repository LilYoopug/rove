//! Lua values -> `model::Value` (DESIGN §4.3, §4.4): bounded, redacted, raw
//! reads only (no metamethod runs: `raw_get`/`lua_next`, the raw metatable,
//! the host's own datatype codecs, never `__tostring`).
use super::{raw, Run};
use crate::envlog::model::{self, CodeOrigin, EnvTable, FuncKind, PathSeg, SegVia, Taint};
use crate::envlog::redact;
use crate::rust_host::world::{self, World};
use base64::Engine as _;
use mlua::{Lua, Value};
use std::collections::HashSet;

/// One event's conversion budget and the tables already shown in it.
pub(crate) struct Conv<'a> {
    pub lua: &'a Lua,
    pub world: Option<&'a World>,
    pub nodes: usize,
    pub seen: HashSet<usize>,
    pub redacted: Option<model::Redaction>,
    /// Table arguments of the record being converted, as they were at the
    /// call (by table address).
    pub snaps: std::collections::HashMap<usize, Snap>,
    /// setmetatable's first argument: shown without the metatable the call sets.
    pub strip_mt: Option<usize>,
}

/// A table's entries and metatable when a call was made (`snap_table`).
pub(crate) struct Snap {
    pub entries: Vec<(Value, Value)>,
    pub mt: Option<mlua::Table>,
}

struct TabState {
    array: Vec<model::Value>,
    hash: Vec<(model::Value, model::Value)>,
    more: u32,
    node_budget: usize,
    next_index: i64,
}

impl<'a> Conv<'a> {
    pub fn new(lua: &'a Lua, world: Option<&'a World>, run: &Run) -> Self {
        Self { lua, world, nodes: run.builder.caps().nodes_per_event, seen: HashSet::new(), redacted: None, snaps: Default::default(), strip_mt: None }
    }

    pub fn reset(&mut self, run: &Run) {
        self.nodes = run.builder.caps().nodes_per_event;
        self.seen.clear();
        self.snaps.clear();
        self.strip_mt = None;
    }

    fn vid(&self, run: &mut Run, ptr: usize) -> model::Vid {
        super::flush::vid_of(self.lua, run, ptr)
    }

    /// A redacted string value: the first `value_max` bytes.
    pub fn string(&mut self, run: &mut Run, bytes: &[u8]) -> model::Value {
        // A whole HTTP response body: size + sha256 + URL, never the text.
        if let Some(url) = super::body_url(bytes) {
            let (clean, redaction) = redact::redact_str(&run.secrets, url.as_bytes());
            if redaction.is_some() {
                self.redacted = self.redacted.or(redaction);
            }
            // A short one keeps its text (redacted): handed on as a kick
            // reason or a message, the log shows what it said.
            let text = (bytes.len() <= model::BODY_TEXT_MAX).then(|| redact::redact_str(&run.secrets, bytes)).and_then(|(t, r)| {
                if r.is_some() {
                    self.redacted = self.redacted.or(r);
                }
                String::from_utf8(t).ok()
            });
            return model::Value::Body { size: bytes.len() as u64, sha256: super::sha256_hex(bytes), url: Some(String::from_utf8_lossy(&clean).into_owned()), text };
        }
        let caps = run.builder.caps().clone();
        let (clean, redaction) = redact::redact_str(&run.secrets, bytes);
        if redaction.is_some() {
            self.redacted = match (self.redacted, redaction) {
                (Some(model::Redaction::Cookie), _) | (_, Some(model::Redaction::Cookie)) => Some(model::Redaction::Cookie),
                (a, b) => a.or(b),
            };
        }
        let len = bytes.len() as u64;
        let cut = clean.len() > caps.value_max;
        let shown = &clean[..clean.len().min(caps.value_max)];
        let sha256 = cut.then(|| super::sha256_hex(&clean));
        match std::str::from_utf8(shown) {
            Ok(text) => model::Value::Str { s: text.to_owned(), len, cut, sha256, taint: None, redacted: redaction, bin: false },
            Err(e) if e.error_len().is_none() && cut => {
                // Cut inside a UTF-8 sequence: back up to the boundary.
                let text = std::str::from_utf8(&shown[..e.valid_up_to()]).unwrap_or("");
                model::Value::Str { s: text.to_owned(), len, cut, sha256, taint: None, redacted: redaction, bin: false }
            }
            Err(_) => model::Value::Str {
                s: base64::engine::general_purpose::STANDARD.encode(shown),
                len,
                cut,
                sha256,
                taint: None,
                redacted: redaction,
                bin: true,
            },
        }
    }

    pub fn value(&mut self, run: &mut Run, v: &Value) -> model::Value {
        self.value_at(run, v, 0)
    }

    fn value_at(&mut self, run: &mut Run, v: &Value, depth: usize) -> model::Value {
        if self.nodes == 0 {
            return model::Value::Budget;
        }
        self.nodes -= 1;
        match v {
            Value::Nil => model::Value::Nil,
            Value::Boolean(b) => model::Value::Bool { v: *b },
            Value::Integer(i) => model::Value::Num { v: *i as f64 },
            Value::Number(n) => model::Value::Num { v: *n },
            Value::Vector(vec) => model::Value::Dt { ty: "Vector3".into(), nums: vec![vec.x() as f64, vec.y() as f64, vec.z() as f64], text: None, parts: vec![] },
            Value::String(s) => {
                let bytes = s.as_bytes().to_vec();
                // A constant of the user's own script is theirs to see; any
                // other string the script got is shown bounded as well.
                self.string(run, &bytes)
            }
            Value::Table(t) => self.table(run, t, depth),
            Value::Function(f) => self.function(run, f),
            Value::Thread(t) => {
                let ptr = t.to_pointer() as usize;
                let tid = unsafe { raw::rove_envlog_tid(t.to_pointer() as *mut mlua::ffi::lua_State) };
                model::Value::Thread { tid: (tid != 0).then_some(tid), vid: self.vid(run, ptr) }
            }
            Value::UserData(ud) => self.userdata(run, v, ud),
            Value::LightUserData(_) => model::Value::Userdata { vid: 0, ty: "lightuserdata".into() },
            Value::Buffer(b) => {
                let bytes = b.to_vec();
                if super::body_url(&bytes).is_some() {
                    return model::Value::Buffer { len: bytes.len() as u64, sha256: super::sha256_hex(&bytes), head: None };
                }
                // A secret anywhere in the buffer: no head at all.
                let hits = run.secrets.scan(&bytes);
                if let Some(kind) = hits.iter().map(|(_, k)| *k).max_by_key(|k| (*k == model::Redaction::Cookie) as u8) {
                    self.redacted = match (self.redacted, kind) {
                        (Some(model::Redaction::Cookie), _) | (_, model::Redaction::Cookie) => Some(model::Redaction::Cookie),
                        (a, b) => a.or(Some(b)),
                    };
                    if kind != model::Redaction::Cookie {
                        return model::Value::Buffer { len: bytes.len() as u64, sha256: super::sha256_hex(&bytes), head: None };
                    }
                }
                let head = base64::engine::general_purpose::STANDARD.encode(&bytes[..bytes.len().min(48)]);
                model::Value::Buffer { len: bytes.len() as u64, sha256: super::sha256_hex(&bytes), head: Some(head) }
            }
            _ => model::Value::Unpinned { ty: v.type_name().into() },
        }
    }

    pub fn env_table(&self, run: &mut Run, ptr: usize) -> Option<EnvTable> {
        let t = run.watched.iter().find(|(p, _)| *p == ptr).map(|(_, which)| which.clone())?;
        Some(match t {
            // getfenv()'s table by its identity: the .lua names it after the
            // getfenv() call that returned it.
            EnvTable::Fenv { .. } => EnvTable::Fenv { vid: super::flush::vid_of(self.lua, run, ptr) },
            t => t,
        })
    }

    fn table(&mut self, run: &mut Run, t: &mlua::Table, depth: usize) -> model::Value {
        let ptr = t.to_pointer() as usize;
        let vid = self.vid(run, ptr);
        if !self.seen.insert(ptr) {
            return model::Value::Ref { vid };
        }
        let caps = run.builder.caps().clone();
        // The executor env and other watched tables are named, not dumped.
        if self.env_table(run, ptr).is_some() {
            return model::Value::Table { vid, array: vec![], hash: vec![], more: 0, depth_cut: true, mt: None };
        }
        if depth >= caps.depth {
            return model::Value::Table { vid, array: vec![], hash: vec![], more: 0, depth_cut: true, mt: None };
        }
        let mut st = TabState { array: Vec::new(), hash: Vec::new(), more: 0, node_budget: caps.nodes_per_value, next_index: 1 };
        // A call's table argument as it was when the call was made (the
        // VM's snapshot), else as it is now.
        let snap = self.snaps.get(&ptr).map(|s| (s.entries.clone(), s.mt.clone()));
        let live_mt = match &snap {
            Some((entries, mt)) => {
                for (k, v) in entries {
                    self.table_entry(run, k, v, depth, caps.entries, &mut st);
                }
                mt.clone()
            }
            None => {
                // Past the entry budget the rest is only counted, and only so
                // far: counting a 50k-entry table on every logged call that
                // holds it (a VM's `it(t, k)` loop step) made the run
                // quadratic. A big table's count is its length then.
                let mut counted = 0u32;
                for pair in t.pairs::<Value, Value>() {
                    let Ok((k, v)) = pair else { break };
                    if st.more > 0 {
                        counted += 1;
                        if counted >= 1024 {
                            st.more = st.more.max((t.raw_len() as u32).saturating_sub(st.array.len() as u32));
                            break;
                        }
                        st.more = st.more.saturating_add(1);
                        continue;
                    }
                    self.table_entry(run, &k, &v, depth, caps.entries, &mut st);
                }
                // setmetatable(t, mt): t's metatable is what the call sets,
                // not part of the argument.
                if self.strip_mt == Some(ptr) { None } else { t.metatable() }
            }
        };
        let mt = live_mt.and_then(|mt| {
            let mptr = mt.to_pointer() as usize;
            let interesting = self.env_table(run, mptr).is_some()
                || matches!(mt.raw_get::<Value>("__index"), Ok(Value::Function(_)))
                || matches!(mt.raw_get::<Value>("__namecall"), Ok(Value::Function(_)));
            interesting.then(|| Box::new(self.table(run, &mt, caps.depth.saturating_sub(1).max(depth + 1))))
        });
        model::Value::Table { vid, array: st.array, hash: st.hash, more: st.more, depth_cut: false, mt }
    }

    fn table_entry(&mut self, run: &mut Run, k: &Value, v: &Value, depth: usize, max_entries: usize, st: &mut TabState) {
        if st.array.len() + st.hash.len() >= max_entries || st.node_budget == 0 || self.nodes == 0 {
            st.more = st.more.saturating_add(1);
            return;
        }
        st.node_budget = st.node_budget.saturating_sub(1);
        let is_next = match k {
            Value::Integer(i) => *i == st.next_index,
            Value::Number(n) => *n == st.next_index as f64,
            _ => false,
        };
        if is_next && st.hash.is_empty() {
            st.next_index += 1;
            let x = self.value_at(run, v, depth + 1);
            st.array.push(x);
            return;
        }
        let key = self.value_at(run, k, depth + 1);
        // Header-like keys hold secrets by name (§7.1): Authorization,
        // x-api-key, Cookie, whatever their value looks like.
        let by_key = match (k, v) {
            (Value::String(name), Value::String(text)) => name.to_str().ok().and_then(|n| redact::secret_header(&n)).map(|kind| (kind, text.as_bytes().len())),
            _ => None,
        };
        let value = match by_key {
            Some((kind, len)) => {
                self.redacted = match (self.redacted, kind) {
                    (Some(model::Redaction::Cookie), _) | (_, model::Redaction::Cookie) => Some(model::Redaction::Cookie),
                    (a, b) => a.or(Some(b)),
                };
                if kind == model::Redaction::Cookie {
                    // Shown as it is, only flagged (see redact_str).
                    match self.value_at(run, v, depth + 1) {
                        model::Value::Str { s, len, cut, sha256, taint, bin, .. } => model::Value::Str { s, len, cut, sha256, taint, redacted: Some(kind), bin },
                        other => other,
                    }
                } else {
                    model::Value::Str { s: redact::placeholder(kind).into(), len: len as u64, cut: false, sha256: None, taint: None, redacted: Some(kind), bin: false }
                }
            }
            None => self.value_at(run, v, depth + 1),
        };
        st.hash.push((key, value));
    }

    pub fn function(&mut self, run: &mut Run, f: &mlua::Function) -> model::Value {
        let ptr = f.to_pointer() as usize;
        let vid = self.vid(run, ptr);
        let info = f.info();
        let line = info.line_defined.map_or(-1, |l| l as i32);
        let mut marked = false;
        let mut chunk = 0u32;
        let is_c = info.what == "C" || info.source.as_deref() == Some("=[C]");
        if !is_c {
            unsafe {
                let _ = self.lua.exec_raw::<()>((f.clone(),), |state| {
                    marked = raw::rove_envlog_fn_marked(state, -1) != 0;
                });
            }
            if marked {
                if let Some(c) = run.flush.chunk_of_function(ptr) {
                    chunk = c;
                }
            }
        }
        let named = run.names.get(&ptr).cloned();
        let kind = if let Some(n) = &named {
            if n.executor { FuncKind::Executor } else { FuncKind::Builtin }
        } else if marked {
            if chunk == 0 { FuncKind::Script } else { FuncKind::LoadedChunk { chunk } }
        } else if is_c {
            FuncKind::C
        } else {
            FuncKind::Game { script: info.source.clone().filter(|s| !s.starts_with("=rove")) }
        };
        // A method read off an object (`signal.Connect`) is a C function:
        // a script function is never named after one, even at an address
        // a freed method value once had.
        let method = if is_c { run.flush.method_names.get(&ptr).cloned() } else { None };
        let name = named.map(|n| n.name).or(method).or(info.name.clone());
        let (mut params, mut vararg) = (Vec::new(), false);
        if !is_c {
            let mut names = [std::ptr::null::<std::ffi::c_char>(); 16];
            let mut lens = [0usize; 16];
            let (mut np, mut va) = (0i32, 0i32);
            let mut ok = 0;
            unsafe {
                let _ = self.lua.exec_raw::<()>((f.clone(),), |state| {
                    ok = raw::rove_envlog_fn_params(state, -1, &mut np, &mut va, names.as_mut_ptr(), lens.as_mut_ptr(), 16);
                });
            }
            if ok != 0 {
                vararg = va != 0;
                for i in 0..(np.max(0) as usize).min(16) {
                    let name = if names[i].is_null() {
                        None
                    } else {
                        std::str::from_utf8(unsafe { std::slice::from_raw_parts(names[i] as *const u8, lens[i]) }).ok().map(str::to_owned)
                    };
                    // Only plain identifiers (they are printed into the .lua).
                    let name = name.filter(|n| !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !n.as_bytes()[0].is_ascii_digit());
                    params.push(name.unwrap_or_else(|| format!("arg{}", i + 1)));
                }
            }
        }
        model::Value::Func { vid, kind, name, line, params, vararg }
    }

    fn userdata(&mut self, run: &mut Run, v: &Value, ud: &mlua::AnyUserData) -> model::Value {
        if let Some(id) = world::instance_id(v) {
            let mut out = self.instance(&id);
            if let model::Value::Instance { iref, created_by_run, .. } = &mut out {
                *created_by_run = run.flush.created.contains(iref.as_str());
            }
            return out;
        }
        // Datatypes through the host's own codecs (no metamethod).
        if let Ok(json) = super::super::values::to_json(self.lua, v) {
            if let Some((tag, payload)) = json.as_object().and_then(|o| (o.len() == 1).then(|| o.iter().next()).flatten()) {
                let ty = datatype_name(tag);
                if ty == "EnumItem" || ty == "Enum" {
                    // {"$enum":{"type":"Material","value":256}} -> Enum.Material.Metal
                    let et = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    let path = match (payload.get("value").and_then(|v| v.as_i64()), payload.get("name").and_then(|n| n.as_str())) {
                        (_, Some(name)) if !et.is_empty() => format!("Enum.{et}.{name}"),
                        (Some(v), _) if !et.is_empty() => match super::super::enums::catalog_name(et, v) {
                            Some(name) => format!("Enum.{et}.{name}"),
                            None => format!("Enum.{et}.{v}"),
                        },
                        _ => payload.as_str().map(str::to_owned).unwrap_or_else(|| payload.to_string()),
                    };
                    return model::Value::Enum { path };
                }
                if ty == "TweenInfo" {
                    let (nums, text) = tween_info(payload);
                    return model::Value::Dt { ty, nums, text: Some(text), parts: vec![] };
                }
                let mut nums = Vec::new();
                collect_nums(payload, &mut nums);
                if ty == "PhysicalProperties" {
                    nums.truncate(5);
                }
                let text = payload.as_str().map(str::to_owned).or_else(|| payload.get("name").and_then(|n| n.as_str()).map(str::to_owned));
                return model::Value::Dt { ty, nums, text, parts: vec![] };
            }
        }
        let ptr = ud.to_pointer() as usize;
        let ty = ud
            .metatable()
            .ok()
            .and_then(|mt| mt.get::<Value>("__type").ok())
            .and_then(|t| match t {
                Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
                _ => None,
            })
            .or_else(|| ud.type_name().ok().map(|s| s.to_string_lossy().to_string()))
            .unwrap_or_else(|| "userdata".into());
        match ty.as_str() {
            "RBXScriptConnection" => model::Value::Conn { vid: self.vid(run, ptr) },
            _ => model::Value::Userdata { vid: self.vid(run, ptr), ty },
        }
    }

    pub fn instance(&mut self, id: &str) -> model::Value {
        let Some(world) = self.world else {
            return model::Value::Instance { iref: format!("iref:{id}"), class: "Instance".into(), name: String::new(), path: vec![], in_datamodel: false, created_by_run: false };
        };
        let class = world.nodes.class_name(id).unwrap_or("Instance").to_owned();
        let name = world.nodes.header_name(id).map(|n| n.into_owned()).unwrap_or_default();
        let mut path = Vec::new();
        let local_player = super::super::services::live_local_player(world).map(str::to_owned);
        let mut current = Some(id.to_owned());
        let mut in_datamodel = false;
        let mut guard = 0;
        while let Some(at) = current {
            guard += 1;
            if guard > 300 {
                break;
            }
            let class_at = world.nodes.class_name(&at).unwrap_or("Instance").to_owned();
            if class_at == "DataModel" {
                in_datamodel = true;
                break;
            }
            let parent = world.nodes.parent_str(&at).flatten().map(|p| p.into_owned());
            let parent_is_game = parent.as_deref().and_then(|p| world.nodes.class_name(p)) == Some("DataModel");
            // The local player is `Players.LocalPlayer` (in the .lua too:
            // the account's name is not part of what the script did).
            let seg_name = if local_player.as_deref() == Some(at.as_str()) && class_at == "Player" {
                "LocalPlayer".to_owned()
            } else {
                world.nodes.header_name(&at).map(|n| n.into_owned()).unwrap_or_default()
            };
            path.push(PathSeg {
                name: seg_name,
                via: if parent_is_game {
                    SegVia::Service
                } else if parent.is_none() {
                    SegVia::NilParent
                } else {
                    SegVia::Index
                },
                class: class_at,
            });
            current = parent;
        }
        path.reverse();
        model::Value::Instance { iref: format!("iref:{id}"), class, name, path, in_datamodel, created_by_run: false }
    }
}

/// A TweenInfo's values (§4.3): nums = time, repeat count, reverses (0/1),
/// delay; text = `Style.Direction`. The host writes TweenInfo as the
/// 6-tuple `[time, style, direction, repeats, reverses, delay]` (sequences.rs);
/// the named wire object is read too.
pub(crate) fn tween_info(payload: &serde_json::Value) -> (Vec<f64>, String) {
    fn number(v: Option<&serde_json::Value>) -> Option<f64> {
        let v = v?;
        v.as_f64()
            .or_else(|| v.get("$enum").and_then(|e| e.get("value")).and_then(|x| x.as_f64()))
            .or_else(|| match v.as_str().or_else(|| v.as_object().and_then(|o| o.values().next()).and_then(|x| x.as_str())) {
                Some("inf") => Some(f64::INFINITY),
                Some("-inf") => Some(f64::NEG_INFINITY),
                Some("nan") => Some(f64::NAN),
                _ => None,
            })
    }
    let (time, style, direction, repeats, reverses, delay) = match payload.as_array() {
        Some(a) => (number(a.first()), number(a.get(1)), number(a.get(2)), number(a.get(3)), a.get(4).and_then(|v| v.as_bool()), number(a.get(5))),
        None => (
            number(payload.get("time")),
            number(payload.get("easing_style")),
            number(payload.get("easing_direction")),
            number(payload.get("repeat_count")),
            payload.get("reverses").and_then(|v| v.as_bool()),
            number(payload.get("delay_time")),
        ),
    };
    let enum_name = |v: Option<f64>, et: &str| -> String {
        let v = v.unwrap_or(0.0) as i64;
        super::super::enums::catalog_name(et, v).map(|n| n.to_string()).unwrap_or_else(|| v.to_string())
    };
    let nums = vec![time.unwrap_or(1.0), repeats.unwrap_or(0.0), reverses.map_or(0.0, |b| b as u8 as f64), delay.unwrap_or(0.0)];
    (nums, format!("{}.{}", enum_name(style, "EasingStyle"), enum_name(direction, "EasingDirection")))
}

fn datatype_name(tag: &str) -> String {
    let lower = tag.trim_start_matches('$').replace('_', "").to_ascii_lowercase();
    let t = lower.as_str();
    match t {
        "vector3int16" => "Vector3int16",
        "vector2int16" => "Vector2int16",
        "region3" => "Region3",
        "region3int16" => "Region3int16",
        "datetime" => "DateTime",
        "tweeninfo" => "TweenInfo",
        "physicalproperties" => "PhysicalProperties",
        "vector3" => "Vector3",
        "vector2" => "Vector2",
        "cframe" => "CFrame",
        "color3" => "Color3",
        "udim" => "UDim",
        "udim2" => "UDim2",
        "brickcolor" => "BrickColor",
        "rect" => "Rect",
        "ray" => "Ray",
        "numberrange" => "NumberRange",
        "numbersequence" => "NumberSequence",
        "colorsequence" => "ColorSequence",
        "enum" | "enumitem" => "EnumItem",
        other => return other.to_owned(),
    }
    .to_owned()
}

fn collect_nums(v: &serde_json::Value, out: &mut Vec<f64>) {
    if out.len() > 64 {
        return;
    }
    match v {
        serde_json::Value::Number(n) => out.push(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_nums(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| collect_nums(x, out)),
        _ => {}
    }
}

/// Code shown as size + sha256 + origin, never dumped (§7.3).
pub(crate) fn code(bytes: &[u8], origin: CodeOrigin) -> model::Value {
    model::Value::Code { size: bytes.len() as u64, sha256: super::sha256_hex(bytes), origin }
}

pub(crate) fn _taint_unused(_: Taint) {}

#[cfg(test)]
mod tween_info_tests {
    use super::tween_info;
    use serde_json::json;

    #[test]
    fn reads_the_host_tuple_and_the_wire_object() {
        // The host's 6-tuple (sequences.rs): time, style, direction, repeats, reverses, delay.
        let (nums, text) = tween_info(&json!([2.5, 3, 1, 3, true, 0.25]));
        assert_eq!(nums, vec![2.5, 3.0, 1.0, 0.25]);
        assert_eq!(text, "Quad.Out");
        let (nums, text) = tween_info(&json!([0.75, 6, 2, -1, false, 0]));
        assert_eq!(nums, vec![0.75, -1.0, 0.0, 0.0]);
        assert_eq!(text, "Bounce.InOut");
        let (nums, text) = tween_info(&json!({"time": 1.5, "easing_style": 2, "easing_direction": 0, "repeat_count": 2, "reverses": true, "delay_time": 0.5}));
        assert_eq!(nums, vec![1.5, 2.0, 1.0, 0.5]);
        assert_eq!(text, "Back.In");
    }
}
