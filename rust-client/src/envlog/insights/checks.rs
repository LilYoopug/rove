//! What the script checked (envmore): executor APIs it looked for or used (with what Rove
//! had: there, missing, or under another name), its probes of the environment (with the value
//! Rove returned and the events right after), and why the run ended, next to the last probe
//! before it. Only "the value Rove returned" is said; nothing here claims what a script
//! detected.
use super::{short, Check, End, ExecApi, Executor};
use crate::envlog::model::*;
use std::collections::HashMap;

/// UNC / sUNC names by category (one table: the categories, the names, nothing else).
const UNC: &[(&str, &[&str])] = &[
    ("closures", &["checkcaller", "clonefunction", "getcallingscript", "getscriptclosure", "hookfunction", "hookmetamethod", "iscclosure", "islclosure", "isexecutorclosure", "loadstring", "newcclosure", "newlclosure", "restorefunction", "replaceclosure", "isfunctionhooked", "checkclosure", "isourclosure", "detour_function", "hookfunc", "isnewcclosure", "getfunctionhash"]),
    ("metatable", &["getrawmetatable", "setrawmetatable", "setreadonly", "isreadonly", "makewriteable", "makereadonly", "make_writeable", "make_readonly", "getnamecallmethod", "setnamecallmethod"]),
    ("cache", &["cache.invalidate", "cache.iscached", "cache.replace", "cloneref", "compareinstances"]),
    ("console", &["rconsoleclear", "rconsolecreate", "rconsoledestroy", "rconsoleinput", "rconsoleprint", "rconsolesettitle", "rconsolename", "consoleclear", "consolecreate", "consoledestroy", "consoleinput", "consoleprint", "consolesettitle"]),
    ("crypt", &["crypt", "crypt.base64encode", "crypt.base64decode", "crypt.base64_encode", "crypt.base64_decode", "crypt.encrypt", "crypt.decrypt", "crypt.generatebytes", "crypt.generatekey", "crypt.hash", "base64_encode", "base64_decode", "base64encode", "base64decode", "lz4compress", "lz4decompress"]),
    ("debug", &["debug.getconstant", "debug.getconstants", "debug.getinfo", "debug.getproto", "debug.getprotos", "debug.getstack", "debug.getupvalue", "debug.getupvalues", "debug.setconstant", "debug.setstack", "debug.setupvalue", "debug.getregistry", "debug.setmetatable", "getconstants", "getupvalues", "getupvalue", "setupvalue", "getconstant", "setconstant", "getprotos", "getproto", "getstack", "setstack"]),
    ("filesystem", &["readfile", "writefile", "appendfile", "listfiles", "isfile", "isfolder", "makefolder", "delfolder", "delfile", "loadfile", "dofile", "getcustomasset"]),
    ("input", &["isrbxactive", "isgameactive", "mouse1click", "mouse1press", "mouse1release", "mouse2click", "mouse2press", "mouse2release", "mousemoveabs", "mousemoverel", "mousescroll", "keypress", "keyrelease", "keytap"]),
    ("instances", &["fireclickdetector", "fireproximityprompt", "firetouchinterest", "getcallbackvalue", "getconnections", "getcustomasset", "gethiddenproperty", "sethiddenproperty", "gethui", "getinstances", "getnilinstances", "isscriptable", "setscriptable", "firesignal", "replicatesignal"]),
    ("misc", &["identifyexecutor", "getexecutorname", "lz4compress", "lz4decompress", "messagebox", "queue_on_teleport", "queueonteleport", "request", "http_request", "setclipboard", "toclipboard", "getclipboard", "setfpscap", "getfpscap", "gethwid", "setrbxclipboard", "getgenv", "getrenv", "getsenv", "getmenv", "getreg", "getgc", "filtergc", "getthreadidentity", "setthreadidentity", "getidentity", "setidentity", "getthreadcontext", "setthreadcontext", "printidentity", "isparallel", "run_on_actor", "getactors", "httpget", "saveinstance", "decompile"]),
    ("scripts", &["getscriptbytecode", "getscripthash", "getscripts", "getrunningscripts", "getloadedmodules", "getsenv", "getscriptfunction", "getcallingscript"]),
    ("drawing", &["Drawing", "Drawing.new", "Drawing.Fonts", "isrenderobj", "getrenderproperty", "setrenderproperty", "cleardrawcache"]),
    ("websocket", &["WebSocket", "WebSocket.connect", "WebSocket.Connect"]),
    ("signals", &["hooksignal", "restoresignal", "issignalhooked", "getsignalarguments", "firesignal"]),
];

/// Other executors' own names: a read of one asks which executor this is.
const FOREIGN: &[&str] = &[
    "syn", "fluxus", "KRNL_LOADED", "Krnl", "iskrnlclosure", "is_sirhurt_closure", "pebc_execute", "secure_load", "is_synapse_function", "issentinelclosure",
    "SENTINEL_LOADED", "PROTOSMASHER_LOADED", "is_protosmasher_closure", "OXYGEN_LOADED", "Oxygen", "ScriptWare", "isscriptware", "Delta", "Xeno", "Solara",
    "Wave", "Celery", "Arceus", "Codex", "Hydrogen", "MacSploit", "Electron", "Evon", "Trigon", "Comet", "Nihon", "Swift", "AWP", "Zenith", "Seliware",
    "Velocity", "Volcano", "syn_checkcaller", "syn_getgenv", "syn_context_get", "syn_context_set", "SimpleSpy", "Hydroxide", "jit",
];

/// Plain Luau / Roblox globals: a read of one is no executor check.
const LUAU: &[&str] = &[
    "print", "warn", "error", "assert", "type", "typeof", "tostring", "tonumber", "pairs", "ipairs", "next", "select", "unpack", "pcall", "xpcall", "rawget",
    "rawset", "rawequal", "rawlen", "setmetatable", "getmetatable", "getfenv", "setfenv", "require", "newproxy", "gcinfo", "collectgarbage", "string", "table",
    "math", "bit32", "utf8", "os", "coroutine", "task", "buffer", "debug", "game", "workspace", "Workspace", "script", "shared", "_G", "_VERSION", "Instance",
    "Vector3", "Vector2", "CFrame", "Color3", "UDim", "UDim2", "Enum", "BrickColor", "Ray", "Region3", "TweenInfo", "NumberRange", "NumberSequence",
    "ColorSequence", "Rect", "Axes", "Faces", "PhysicalProperties", "Random", "DateTime", "RaycastParams", "OverlapParams", "Font", "Path2DControlPoint",
    "SharedTable", "wait", "delay", "spawn", "tick", "time", "elapsedTime", "settings", "UserSettings", "stats", "plugin", "version", "printidentity",
    "NumberSequenceKeypoint", "ColorSequenceKeypoint", "Vector3int16", "Vector2int16", "Region3int16", "CatalogSearchParams", "DockWidgetPluginGuiInfo",
    "PathWaypoint", "Content", "vector", "loadstring",
];

fn category_of(name: &str) -> Option<&'static str> {
    UNC.iter().find(|(_, names)| names.contains(&name)).map(|(c, _)| *c)
}

fn base(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

const CHECK_KINDS: &[(&str, &[&str])] = &[
    ("identity", &["identifyexecutor", "getexecutorname", "getthreadidentity", "getidentity", "getthreadcontext", "get_thread_identity", "printidentity", "whatexecutor"]),
    ("closure", &["iscclosure", "islclosure", "isexecutorclosure", "checkclosure", "isourclosure", "is_synapse_function", "isnewcclosure", "iskrnlclosure", "is_sirhurt_closure", "issentinelclosure", "is_protosmasher_closure"]),
    ("integrity", &["getfunctionhash", "checkcaller", "getscriptbytecode", "getscripthash", "getcallingscript", "isscriptable"]),
    ("hooks", &["isfunctionhooked", "isreadonly", "getrawmetatable", "issignalhooked"]),
    ("timing", &["os.clock", "tick", "elapsedTime", "time", "os.time", "DateTime.now"]),
    ("gc", &["getgc", "filtergc", "getreg", "getregistry", "getinstances", "getnilinstances", "getscripts", "getrunningscripts", "getloadedmodules", "getconnections", "debug.getregistry"]),
    ("error_format", &["debug.traceback"]),
];

#[derive(Default)]
pub struct Checks {
    found: Vec<Check>,
    more: u64,
    /// Checks still taking their `next` events (indexes into `found`).
    pending: Vec<usize>,
    api: Vec<ExecApi>,
    api_ix: HashMap<String, usize>,
    api_more: u64,
    /// Function identity -> the first name it was read under (aliases).
    seen_funcs: HashMap<Vid, String>,
    /// The last caught error (seq, message) for `error_format`.
    caught: Option<(u64, String)>,
    /// Uncaught errors (seq, message), the first 32.
    errors: Vec<(u64, String)>,
    last_error: Option<(u64, String, Option<u64>)>,
    last_kick: Option<(u64, Option<String>, Option<u64>)>,
    last_check: Option<u64>,
    last_seq: u64,
    /// Unknown names taken into the executor table so far (at most UNKNOWN_MAX).
    unknown: usize,
}

const UNKNOWN_MAX: usize = 32;

fn call_text(name: &str, args: &[Value]) -> String {
    let a: Vec<String> = args.iter().take(2).map(short).collect();
    let more = if args.len() > 2 { ", …" } else { "" };
    format!("{name}({}{more})", a.join(", "))
}

fn answer(ret: &Option<Vec<Value>>, errored: &Option<String>) -> String {
    if let Some(e) = errored {
        return format!("error: {}", e.chars().take(120).collect::<String>());
    }
    match ret.as_deref() {
        None => "(no result logged)".into(),
        Some([]) => "nothing".into(),
        Some(vs) => vs.iter().take(3).map(short).collect::<Vec<_>>().join(", "),
    }
}

impl Checks {
    fn push(&mut self, ev: &Event, kind: &str, call: String, answer: String) {
        self.last_check = Some(ev.seq);
        if self.found.len() >= super::CHECKS_MAX {
            self.more += 1;
            return;
        }
        self.found.push(Check { seq: ev.seq, line: ev.caller.line, kind: kind.to_owned(), call, answer, next: Vec::new() });
        self.pending.push(self.found.len() - 1);
        if self.pending.len() > 16 {
            self.pending.remove(0);
        }
    }

    fn api_entry(&mut self, name: &str) -> Option<&mut ExecApi> {
        if let Some(i) = self.api_ix.get(name) {
            return self.api.get_mut(*i);
        }
        if self.api.len() >= super::EXECUTOR_MAX {
            self.api_more += 1;
            return None;
        }
        let (category, unc) = match category_of(name) {
            Some(c) => (c, Some(true)),
            None if FOREIGN.contains(&name) => ("other executors", Some(false)),
            None => ("unknown", None),
        };
        self.api.push(ExecApi { name: name.to_owned(), unc, category: category.to_owned(), checked_seq: None, called_seq: None, result: "ok".into(), hard_need_guess: None });
        self.api_ix.insert(name.to_owned(), self.api.len() - 1);
        self.api.last_mut()
    }

    /// A read of a global (or an env table entry, or `a.b`) by name.
    fn read(&mut self, ev: &Event, name: &str, value: &Value) {
        let known = category_of(name).is_some() || FOREIGN.contains(&name);
        let nil = matches!(value, Value::Nil);
        if LUAU.contains(&name) || (!known && !nil) || name.is_empty() || name.len() > 64 {
            return;
        }
        // An unknown name read as nil goes in the executor table only when it could be a
        // function's name (an identifier, maybe dotted), and only the first UNKNOWN_MAX of them:
        // a script indexing getgenv() with its own keys ("probe1".."probe1500", markup, data)
        // is not looking for executor functions.
        if !known {
            let ident = name.split('.').all(|p| {
                let mut b = p.bytes();
                b.next().is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
            });
            if !ident || name.len() > 40 || (!self.api_ix.contains_key(name) && self.unknown >= UNKNOWN_MAX) {
                return;
            }
            if !self.api_ix.contains_key(name) {
                self.unknown += 1;
            }
        }
        let result = match value {
            Value::Nil => "missing".to_owned(),
            Value::Func { name: Some(real), .. } if base(real) != base(name) && !real.is_empty() => format!("alias_of:{real}"),
            _ => "ok".to_owned(),
        };
        let seq = ev.seq;
        if let Some(a) = self.api_entry(name) {
            if a.checked_seq.is_none() {
                a.checked_seq = Some(seq);
                if a.called_seq.is_none() {
                    a.result = result;
                }
            }
        }
        if FOREIGN.contains(&name) {
            self.push(ev, "identity", format!("read {name}"), short(value));
        }
        if let Value::Func { vid, .. } = value {
            match self.seen_funcs.get(vid) {
                Some(first) if first != name => {
                    let first = first.clone();
                    self.push(ev, "aliases", format!("read {first} and {name}"), "the same function".into());
                }
                Some(_) => {}
                None => {
                    if self.seen_funcs.len() < 4096 {
                        self.seen_funcs.insert(*vid, name.to_owned());
                    }
                }
            }
        }
    }

    pub fn add(&mut self, ev: &Event) {
        // The events right after each pending check.
        if !self.pending.is_empty() {
            let seq = ev.seq;
            let found = &mut self.found;
            self.pending.retain(|i| {
                let c = &mut found[*i];
                if c.seq != seq && c.next.len() < 3 {
                    c.next.push(seq);
                }
                c.next.len() < 3
            });
        }
        self.last_seq = self.last_seq.max(ev.seq);
        let kind = match &ev.kind {
            EventKind::Repeat { of, .. } => of.as_ref(),
            k => k,
        };
        match kind {
            EventKind::GlobalRead { name, value } => self.read(ev, name, value),
            EventKind::ImportRead { path, value } => {
                let name = path.join(".");
                self.read(ev, &name, value);
            }
            EventKind::EnvRead { table, key: Value::Str { s, .. }, value } => match table {
                EnvTable::Genv | EnvTable::Renv | EnvTable::G | EnvTable::Fenv { .. } => {
                    let s = s.clone();
                    self.read(ev, &s, value)
                }
                EnvTable::Metatable { of } if matches!(s.as_str(), "__namecall" | "__index" | "__newindex") => {
                    self.push(ev, "hooks", format!("read the metatable of {} .{s}", short(of)), short(value));
                }
                _ => {}
            },
            EventKind::Index { target: Value::Instance { class, .. }, key, value } => {
                if class == "DataModel" && matches!(key.as_str(), "PlaceId" | "JobId" | "GameId" | "PlaceVersion" | "CreatorId" | "CreatorType" | "PrivateServerId" | "PrivateServerOwnerId") {
                    self.push(ev, "game", format!("read game.{key}"), short(value));
                }
            }
            EventKind::Call { callee, args, ret, .. } => {
                let name = match callee {
                    Callee::Executor { name, .. } | Callee::Builtin { name } => Some(name.as_str()),
                    Callee::Method { class, method, .. } => {
                        if class == "RunService" && matches!(method.as_str(), "IsStudio" | "IsServer" | "IsClient" | "IsRunMode" | "IsRunning" | "IsEdit") {
                            self.push(ev, "game", format!("RunService:{method}()"), answer(ret, &ev.errored));
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(name) = name {
                    if let Callee::Executor { name, alias } = callee {
                        let seq = ev.seq;
                        let errored = ev.errored.is_some();
                        for n in std::iter::once(name.as_str()).chain(alias.as_deref()) {
                            if category_of(n).is_some() || FOREIGN.contains(&n) {
                                if let Some(a) = self.api_entry(n) {
                                    if a.called_seq.is_none() {
                                        a.called_seq = Some(seq);
                                        if a.result == "missing" || a.result == "ok" {
                                            a.result = if errored { "error".into() } else { "ok".into() };
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let kind = CHECK_KINDS.iter().find(|(_, ns)| ns.contains(&name) || ns.contains(&base(name))).map(|(k, _)| *k);
                    let kind = kind.or_else(|| {
                        // debug.info(f, "s") / debug.getinfo(f) of a builtin or C function: is it still Roblox's?
                        (matches!(base(name), "info" | "getinfo") && matches!(args.first(), Some(Value::Func { kind: FuncKind::Builtin | FuncKind::C | FuncKind::Executor, .. })))
                            .then_some("integrity")
                    });
                    let kind = kind.or_else(|| {
                        // Something done with the message of the error it just caught.
                        let (cseq, msg) = self.caught.as_ref()?;
                        (ev.seq <= cseq + 6 && args.iter().any(|a| matches!(a, Value::Str { s, .. } if s.len() >= 8 && (msg.contains(s.as_str()) || s.contains(msg.as_str())))))
                            .then_some("error_format")
                    });
                    if let Some(kind) = kind {
                        self.push(ev, kind, call_text(name, args), answer(ret, &ev.errored));
                    }
                }
                if let Callee::Method { class, method, .. } = callee {
                    if class == "Player" && method == "Kick" {
                        let reason = args.first().and_then(|a| match a {
                            Value::Str { s, .. } => Some(s.chars().take(200).collect()),
                            Value::Body { text: Some(t), .. } => Some(t.chars().take(200).collect()),
                            _ => None,
                        });
                        self.last_kick = Some((ev.seq, reason, self.last_check));
                    }
                }
            }
            EventKind::Error { message, uncaught, .. } => {
                if *uncaught {
                    if self.errors.len() < 32 {
                        self.errors.push((ev.seq, message.clone()));
                    }
                    self.last_error = Some((ev.seq, message.chars().take(300).collect(), self.last_check));
                } else {
                    self.caught = Some((ev.seq, message.chars().take(300).collect()));
                }
            }
            _ => {}
        }
    }

    /// (checks, end, executor table, checks past the cap, executor entries past the cap)
    pub fn report(&self, log: &EnvLog) -> (Vec<Check>, Option<End>, Executor, u64, u64) {
        const NEAR: u64 = 20;
        let near = |at: u64, check: Option<u64>| check.filter(|c| at >= *c && at - c <= NEAR);
        let end = match &log.state {
            RunStateKind::Running => None,
            RunStateKind::Ended { reason } => {
                let kicked = self.last_kick.as_ref().filter(|(s, _, _)| self.last_seq.saturating_sub(*s) <= 5);
                Some(if let Some((seq, msg, check)) = kicked {
                    End { cause: "kick".into(), seq: Some(*seq), message: msg.clone(), after_check: near(*seq, *check), guess: true }
                } else {
                    match reason.as_str() {
                        "error" => match &self.last_error {
                            Some((seq, msg, check)) => End { cause: "error".into(), seq: Some(*seq), message: Some(msg.clone()), after_check: near(*seq, *check), guess: true },
                            None => End { cause: "error".into(), guess: true, ..Default::default() },
                        },
                        "idle" => End { cause: "idle".into(), seq: (self.last_seq > 0).then_some(self.last_seq), after_check: near(self.last_seq, self.last_check), guess: true, message: None },
                        other => End { cause: other.into(), guess: true, ..Default::default() },
                    }
                })
            }
        };
        let mut api = self.api.clone();
        for a in &mut api {
            if a.result != "missing" {
                continue;
            }
            let Some(at) = a.checked_seq else { continue };
            // A missing API it needed: an uncaught error soon after, or one that names it.
            let need = self.errors.iter().any(|(s, m)| (*s >= at && *s - at <= NEAR) || m.contains(a.name.as_str()));
            a.hard_need_guess = Some(need);
        }
        (self.found.clone(), end, Executor { checked: api }, self.more, self.api_more)
    }
}
