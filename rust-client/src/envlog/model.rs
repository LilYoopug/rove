//! The env log's event schema (DESIGN §4), frozen at the skeleton commit.
//! Shared by the engine hooks (producer), the builder, the renderers, rove-web
//! (through the JSON) and the web app.
//!
//! Serde rules:
//! - enums that carry data are internally tagged with `t` (unless a different
//!   tag is given), snake_case;
//! - all-unit enums are snake_case strings;
//! - pairs are 2-element JSON arrays;
//! - `f64` goes through [`num`]: finite numbers as JSON numbers, `-0.0` as
//!   `"-0"`, NaN as `"nan"`, ±inf as `"inf"` / `"-inf"`.
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

/// A per-run identity for tables, functions, threads and userdata, in
/// first-seen order.
pub type Vid = u32;

/// The custom f64 (de)serializers (DESIGN §4.1).
pub mod num {
    use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_nan() {
            s.serialize_str("nan")
        } else if v.is_infinite() {
            s.serialize_str(if *v > 0.0 { "inf" } else { "-inf" })
        } else if *v == 0.0 && v.is_sign_negative() {
            s.serialize_str("-0")
        } else {
            s.serialize_f64(*v)
        }
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Repr {
        N(f64),
        S(String),
    }

    fn from_repr<E: de::Error>(r: Repr) -> Result<f64, E> {
        match r {
            Repr::N(n) => Ok(n),
            Repr::S(s) => match s.as_str() {
                "nan" => Ok(f64::NAN),
                "inf" => Ok(f64::INFINITY),
                "-inf" => Ok(f64::NEG_INFINITY),
                "-0" => Ok(-0.0),
                other => Err(E::custom(format!("not a number: {other:?}"))),
            },
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        from_repr(Repr::deserialize(d)?)
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct W(#[serde(with = "super::num")] f64);

    pub mod opt {
        use super::W;
        use serde::{Deserialize, Deserializer, Serialize, Serializer};
        pub fn serialize<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
            v.map(W).serialize(s)
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
            Ok(Option::<W>::deserialize(d)?.map(|w| w.0))
        }
    }

    pub mod vec {
        use super::W;
        use serde::{Deserialize, Deserializer, Serializer};
        pub fn serialize<S: Serializer>(v: &[f64], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(v.iter().map(|n| W(*n)))
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
            Ok(Vec::<W>::deserialize(d)?.into_iter().map(|w| w.0).collect())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvLog {
    pub schema: u32,
    pub run: String,
    pub script: ScriptInfo,
    pub mode: ModeInfo,
    pub started_unix_ms: u64,
    pub duration_us: u64,
    /// index = tid - 1
    pub threads: Vec<ThreadInfo>,
    /// 0 = the script
    pub chunks: Vec<ChunkInfo>,
    /// The head, seq-ordered.
    pub events: Vec<Event>,
    /// The tail ring after the cut.
    pub tail: Vec<Event>,
    pub flagged_after_cut: Vec<Event>,
    pub cut: Option<CutInfo>,
    pub counters: Counters,
    /// Severity order (§7.5).
    pub flags: Vec<FlagCount>,
    pub state: RunStateKind,
    /// The data trace and crypto report (envcrypto); absent in older logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crypto: Option<Box<super::crypto::CryptoLog>>,
    /// What the run did, put together (envmore: leaks, checks, executor API, functions,
    /// revealed strings); set when the run ends, absent in older logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insights: Option<Box<super::insights::Report>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub source_shown: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ModeInfo {
    Sandbox { allow_network: bool, fake_status: u16 },
    Client { place_id: Option<i64>, place_name: Option<String>, job_prefix: Option<String>, account_display: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RunStateKind {
    Running,
    Ended { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub t_us: u64,
    pub tid: u32,
    /// §4.2, computed by `EnvLogBuilder::push`.
    pub cat: Category,
    pub caller: Caller,
    pub kind: EventKind,
    pub flags: Vec<Flag>,
    pub note: Option<String>,
    pub waited_us: Option<u64>,
    /// Redacted.
    pub errored: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Caller {
    pub chunk: u32,
    pub line: i32,
    pub func: Option<String>,
    pub linedefined: i32,
    pub closure: Option<Vid>,
    /// The script function handed to a pcall / xpcall on this thread that
    /// this event ran inside (the innermost one still running), when the
    /// event's own closure is deeper (a function it called): replaying
    /// keeps the event inside that pcall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<Vid>,
    /// The hook replacement (hookfunction / hookmetamethod) whose run this
    /// event is inside, when its own closure is deeper (an obfuscator's VM
    /// runs the hook's code in closures of its own): the call of the hooked
    /// function was still running when it happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<Vid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum EventKind {
    /// value Nil = probe
    GlobalRead { name: String, value: Value },
    ImportRead { path: Vec<String>, value: Value },
    GlobalWrite { name: String, value: Value },
    EnvRead { table: EnvTable, key: Value, value: Value },
    EnvWrite { table: EnvTable, key: Value, value: Value },
    Iterate { table: EnvTable, entries: u64 },
    Index { target: Value, key: String, value: Value },
    NewIndex { target: Value, key: String, value: Value, old: Option<Value> },
    Call { callee: Callee, self_: Option<Value>, args: Vec<Value>, ret: Option<Vec<Value>>, api: Option<ApiDetail> },
    Spawn { how: SpawnHow, child: u32, func: Value, #[serde(with = "num::opt")] delay_s: Option<f64>, args: Vec<Value> },
    Connect { signal: Value, how: ConnectHow, func: Value, conn: Value },
    Resume { child: u32, args: Vec<Value> },
    Yield { values: Vec<Value> },
    Load { chunk: u32, origin: CodeOrigin, size: u64, sha256: String, ok: bool, error: Option<String> },
    Error { message: String, uncaught: bool, traceback_line: Option<i32> },
    ThreadEnd { result: ThreadResult },
    HookRun { hook: Vid, method: Option<String>, from_game: u64, from_script: u64, passed_through: u64 },
    /// `of` = the last instance, values summarised.
    Repeat {
        site: Site,
        of: Box<EventKind>,
        n: u64,
        first_seq: u64,
        last_seq: u64,
        /// The first instance, when each one differed from the one before
        /// only in numbers (or the digits of a string) stepping by one fixed
        /// amount: `of` is then exactly the last, and the run a counted loop.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<Box<EventKind>>,
        /// Not every instance had the same receiver and arguments (and no
        /// counted `first` explains them): `of` is only the last one, so a
        /// replay must not call it N times.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        varied: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Site {
    pub chunk: u32,
    pub line: i32,
    pub pc: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum Callee {
    Executor { name: String, alias: Option<String> },
    Builtin { name: String },
    /// through_hook: the script's own __namecall ran it.
    Method { class: String, method: String, through_hook: bool },
    GameFunc { name: Option<String>, script: Option<String>, line: i32 },
    /// Chunk roots and hook originals only.
    ScriptFunc { vid: Vid, name: Option<String>, line: i32 },
    Unknown { vid: Vid },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "api", rename_all = "snake_case")]
pub enum ApiDetail {
    Http {
        op: String,
        url: String,
        method: String,
        headers: Vec<(String, Value)>,
        cookies: Vec<String>,
        body: Option<Value>,
        added_by_rove: Vec<String>,
        sent: bool,
        fake: bool,
        status: Option<u16>,
        resp_headers: Vec<String>,
        resp_len: Option<u64>,
        resp_sha256: Option<String>,
        url_class: Option<UrlClass>,
    },
    Remote { path: String, class: String, outcome: String, reply: Option<Vec<Value>> },
    File { op: String, path: String, size: Option<u64>, sha256: Option<String>, head: Option<Value> },
    Teleport { place_id: Option<i64>, job_id: Option<String>, performed: bool },
    Clipboard { text: Value, forwarded: bool },
    Hook { target: String, hook: Vid, line: i32 },
    Input { target: Option<String>, key: Option<String> },
    Purchase { product: Option<i64>, price: Option<i64>, outcome: String },
    Setting { name: String, old: Option<Value>, new: Value },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Value {
    Nil,
    Bool { v: bool },
    Num { #[serde(with = "num")] v: f64 },
    Str { s: String, len: u64, cut: bool, sha256: Option<String>, taint: Option<Taint>, redacted: Option<Redaction>, bin: bool },
    Table { vid: Vid, array: Vec<Value>, hash: Vec<(Value, Value)>, more: u32, depth_cut: bool, mt: Option<Box<Value>> },
    Instance { iref: String, class: String, name: String, path: Vec<PathSeg>, in_datamodel: bool, created_by_run: bool },
    Func { vid: Vid, kind: FuncKind, name: Option<String>, line: i32, params: Vec<String>, vararg: bool },
    Dt { ty: String, #[serde(with = "num::vec")] nums: Vec<f64>, text: Option<String>, parts: Vec<Value> },
    Enum { path: String },
    Signal { owner: Box<Value>, event: String },
    Conn { vid: Vid },
    Thread { tid: Option<u32>, vid: Vid },
    Buffer { len: u64, sha256: String, head: Option<String> },
    /// ty from raw __type / host class, never via __tostring
    Userdata { vid: Vid, ty: String },
    Ref { vid: Vid },
    Code { size: u64, sha256: String, origin: CodeOrigin },
    /// `text`: a short body's own text (at most `BODY_TEXT_MAX` bytes of
    /// UTF-8, redacted), so a value the script handed on (a kick reason, an
    /// error it shows) can be written as the string it was.
    Body {
        size: u64,
        sha256: String,
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Unpinned { ty: String },
    /// Node budget exhausted here.
    Budget,
}

/// The longest body whose text a value carries (`Value::Body::text`).
pub const BODY_TEXT_MAX: usize = 512;

impl Value {
    /// A short plain string value (no taint, no redaction, not cut).
    pub fn str(s: impl Into<String>) -> Self {
        let s = s.into();
        Value::Str { len: s.len() as u64, s, cut: false, sha256: None, taint: None, redacted: None, bin: false }
    }
    pub fn num(v: f64) -> Self {
        Value::Num { v }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathSeg {
    pub name: String,
    pub via: SegVia,
    pub class: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum SegVia {
    Service,
    Index,
    FindFirstChild,
    WaitForChild { #[serde(with = "num::opt")] timeout: Option<f64> },
    OfClass,
    Ancestor,
    ChildIndex { i: u32, of_n: u32 },
    NilParent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnHow {
    TaskSpawn,
    TaskDefer,
    TaskDelay,
    Spawn,
    Delay,
    CoroutineCreate,
    CoroutineWrap,
    Actor,
    Callback,
    /// The run's root thread (tid 1).
    Root,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ConnectHow {
    Connect,
    Once,
    ConnectParallel,
    Callback { member: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum EnvTable {
    Genv,
    Renv,
    G,
    Shared,
    Metatable { of: Box<Value> },
    /// The script's own function environment (getfenv(), getfenv(1), ...):
    /// not the executor's shared getgenv(). `vid` is the table's identity
    /// (the value getfenv() returned).
    Fenv { vid: Vid },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FuncKind {
    Script,
    LoadedChunk { chunk: u32 },
    Game { script: Option<String> },
    Executor,
    Builtin,
    C,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum CodeOrigin {
    Literal { text: Option<String> },
    Http { url: String },
    File { path: String },
    Decoded { from: Box<CodeOrigin> },
    Ws { url: String },
    Built,
    Asset { id: i64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Taint {
    Body { url: String },
    Code,
    Identity,
    Clipboard,
    File { path: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Redaction {
    Cookie,
    Secret,
    Hwid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlClass {
    Webhook,
    IpGrab,
    CodeHost,
    RobloxAuth,
    Other,
}

/// Flags, declared in severity order (§7.5): earlier is more severe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    Cookie,
    Secret,
    Webhook,
    Exfil,
    RemoteCode,
    Obfuscated,
    Purchase,
    Persistence,
    Teleport,
    Kick,
    FileWrite,
    FileDelete,
    Clipboard,
    Hook,
    Tamper,
    Metatable,
    DisablesGameCode,
    GuiInject,
    RemoteSpam,
    Input,
    Interaction,
    Setting,
    PhysicsExploit,
    CharacterMod,
    HiddenProperty,
    Identity,
    Fingerprint,
    ScansMemory,
    Account,
    Social,
    Chat,
    Voice,
    Http,
    HttpAttempt,
    Remote,
    Websocket,
    FileRead,
    Env,
    IpGrab,
    /// A sandbox run with real network hit its request-rate or volume cap
    /// (env.rove.wtf's abuse guard): the request was refused, not sent.
    NetworkCap,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ThreadResult {
    Returned { values: Vec<Value> },
    Errored { message: String },
    Killed,
    StillRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Globals,
    Executor,
    GameApi,
    Remotes,
    Http,
    Files,
    Tasks,
    Code,
    Errors,
    Hooks,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThreadInfo {
    pub tid: u32,
    pub parent: Option<u32>,
    pub how: SpawnHow,
    pub at: Caller,
    pub func: Value,
    pub runs: u32,
    pub ended: Option<ThreadResult>,
    /// A handler run the sandbox logger caused with fake input (once the
    /// script went idle, or while it never did; not the script's doing):
    /// what it fired, e.g.
    /// `button.MouseButton1Click()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulated: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChunkInfo {
    pub id: u32,
    pub name: String,
    pub origin: CodeOrigin,
    pub size: u64,
    pub sha256: String,
    pub loaded_by: Caller,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CutInfo {
    pub at_seq: u64,
    pub at_t_us: u64,
    pub reason: String,
    pub kept: u64,
    pub total: u64,
    pub top_after: Vec<(String, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlagCount {
    pub flag: Flag,
    pub n: u64,
    pub first_seq: u64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookRunCount {
    pub hook: Vid,
    pub method: Option<String>,
    pub from_game: u64,
    pub from_script: u64,
    pub passed_through: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    pub quiet: Vec<(String, u64)>,
    pub reads: u64,
    pub repeats: Vec<(Site, u64)>,
    /// (callee display, flag, n)
    pub after_cut: Vec<(String, Option<Flag>, u64)>,
    pub hook_runs: Vec<HookRunCount>,
    pub raw_overflow: u64,
    pub unpinned: u64,
    /// Accesses that ran the script's __index / __newindex past the
    /// recorder's per-metatable budget: their runs merge into the ones shown.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub mm_dropped: u64,
    /// The run was cut short (time limit, stop) while these still ran: the
    /// busiest open loops and the calls that never returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_at_end: Option<String>,
}

/// The run's caps (the `envlog.caps` start option, §3.8 and §8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Caps {
    pub events: usize,
    pub tail: usize,
    pub flagged: usize,
    pub value_max: usize,
    pub full_max: usize,
    pub depth: usize,
    pub entries: usize,
    pub nodes_per_value: usize,
    pub nodes_per_event: usize,
    pub site_budget: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            events: 100_000,
            tail: 20_000,
            flagged: 10_000,
            value_max: 512,
            full_max: 65_536,
            depth: 3,
            entries: 200,
            nodes_per_value: 1_000,
            nodes_per_event: 4_000,
            site_budget: 256,
        }
    }
}

/// `envlog.page` filters (§9.2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageFilter {
    pub cats: Option<Vec<Category>>,
    pub kinds: Option<Vec<String>>,
    pub text: Option<String>,
    pub tid: Option<u32>,
    pub flags_only: bool,
    pub caller: Option<u32>,
}

/// One `envlog.page` answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub seq: u64,
    pub events: Vec<Event>,
    pub cut: Option<CutInfo>,
    pub state: RunStateKind,
    pub restart: bool,
}

impl EventKind {
    /// The `k` tag, as the JSON has it.
    pub fn tag(&self) -> &'static str {
        match self {
            EventKind::GlobalRead { .. } => "global_read",
            EventKind::ImportRead { .. } => "import_read",
            EventKind::GlobalWrite { .. } => "global_write",
            EventKind::EnvRead { .. } => "env_read",
            EventKind::EnvWrite { .. } => "env_write",
            EventKind::Iterate { .. } => "iterate",
            EventKind::Index { .. } => "index",
            EventKind::NewIndex { .. } => "new_index",
            EventKind::Call { .. } => "call",
            EventKind::Spawn { .. } => "spawn",
            EventKind::Connect { .. } => "connect",
            EventKind::Resume { .. } => "resume",
            EventKind::Yield { .. } => "yield",
            EventKind::Load { .. } => "load",
            EventKind::Error { .. } => "error",
            EventKind::ThreadEnd { .. } => "thread_end",
            EventKind::HookRun { .. } => "hook_run",
            EventKind::Repeat { .. } => "repeat",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller() -> Caller {
        Caller { chunk: 0, line: 3, func: Some("main".into()), linedefined: 0, closure: Some(1), within: None, hook: None }
    }

    fn ev(seq: u64, kind: EventKind) -> Event {
        Event { seq, t_us: seq * 10, tid: 1, cat: Category::Other, caller: caller(), kind, flags: vec![], note: None, waited_us: None, errored: None }
    }

    fn inst() -> Value {
        Value::Instance {
            iref: "iref:RBX1".into(),
            class: "RemoteEvent".into(),
            name: "Buy".into(),
            path: vec![
                PathSeg { name: "ReplicatedStorage".into(), via: SegVia::Service, class: "ReplicatedStorage".into() },
                PathSeg { name: "Buy".into(), via: SegVia::WaitForChild { timeout: Some(5.0) }, class: "RemoteEvent".into() },
            ],
            in_datamodel: true,
            created_by_run: false,
        }
    }

    fn every_kind() -> Vec<EventKind> {
        let s = Value::str("x");
        vec![
            EventKind::GlobalRead { name: "syn".into(), value: Value::Nil },
            EventKind::ImportRead { path: vec!["string".into(), "format".into()], value: Value::Func { vid: 2, kind: FuncKind::Builtin, name: Some("format".into()), line: -1, params: vec![], vararg: true } },
            EventKind::GlobalWrite { name: "x".into(), value: Value::num(1.0) },
            EventKind::EnvRead { table: EnvTable::Genv, key: Value::str("Loaded"), value: Value::Nil },
            EventKind::EnvWrite { table: EnvTable::Metatable { of: Box::new(inst()) }, key: s.clone(), value: Value::Bool { v: true } },
            EventKind::Iterate { table: EnvTable::G, entries: 4 },
            EventKind::Index { target: inst(), key: "Name".into(), value: s.clone() },
            EventKind::NewIndex { target: inst(), key: "Name".into(), value: s.clone(), old: None },
            EventKind::Call {
                callee: Callee::Executor { name: "request".into(), alias: Some("http_request".into()) },
                self_: None,
                args: vec![Value::Table { vid: 3, array: vec![], hash: vec![(Value::str("Url"), Value::str("https://x"))], more: 0, depth_cut: false, mt: None }],
                ret: Some(vec![Value::Body { size: 12, sha256: "ab".into(), url: Some("https://x".into()), text: None }]),
                api: Some(ApiDetail::Http {
                    op: "http".into(), url: "https://x".into(), method: "GET".into(), headers: vec![("A".into(), s.clone())], cookies: vec![],
                    body: None, added_by_rove: vec!["Rove-Fingerprint".into()], sent: false, fake: true, status: Some(200),
                    resp_headers: vec![], resp_len: Some(0), resp_sha256: None, url_class: Some(UrlClass::Webhook),
                }),
            },
            EventKind::Call { callee: Callee::Method { class: "RemoteEvent".into(), method: "FireServer".into(), through_hook: true }, self_: Some(inst()), args: vec![Value::Dt { ty: "Vector3".into(), nums: vec![1.0, f64::NAN, -0.0], text: None, parts: vec![] }], ret: None, api: Some(ApiDetail::Remote { path: "x".into(), class: "RemoteEvent".into(), outcome: "sent".into(), reply: None }) },
            EventKind::Spawn { how: SpawnHow::TaskDelay, child: 2, func: Value::Ref { vid: 4 }, delay_s: Some(f64::INFINITY), args: vec![] },
            EventKind::Connect { signal: Value::Signal { owner: Box::new(inst()), event: "OnClientEvent".into() }, how: ConnectHow::Callback { member: "OnClientInvoke".into() }, func: Value::Ref { vid: 5 }, conn: Value::Conn { vid: 6 } },
            EventKind::Resume { child: 3, args: vec![Value::Thread { tid: Some(3), vid: 7 }] },
            EventKind::Yield { values: vec![Value::Budget, Value::Unpinned { ty: "table".into() }] },
            EventKind::Load { chunk: 1, origin: CodeOrigin::Decoded { from: Box::new(CodeOrigin::Http { url: "u".into() }) }, size: 9, sha256: "cd".into(), ok: true, error: None },
            EventKind::Error { message: "boom".into(), uncaught: true, traceback_line: Some(4) },
            EventKind::ThreadEnd { result: ThreadResult::Returned { values: vec![Value::Enum { path: "Enum.KeyCode.E".into() }] } },
            EventKind::HookRun { hook: 8, method: Some("FireServer".into()), from_game: 3, from_script: 1, passed_through: 2 },
            EventKind::Repeat { site: Site { chunk: 0, line: 9, pc: 12 }, of: Box::new(EventKind::Yield { values: vec![] }), n: 37, first_seq: 1, last_seq: 99, first: None, varied: false },
            EventKind::Call { callee: Callee::GameFunc { name: None, script: Some("Players.LocalPlayer.PlayerScripts.X".into()), line: 2 }, self_: None, args: vec![Value::Buffer { len: 3, sha256: "e".into(), head: Some("AQID".into()) }, Value::Userdata { vid: 9, ty: "WebSocket".into() }, Value::Code { size: 1, sha256: "f".into(), origin: CodeOrigin::Asset { id: 5 } }], ret: Some(vec![]), api: Some(ApiDetail::Setting { name: "fps".into(), old: None, new: Value::num(f64::NEG_INFINITY) }) },
        ]
    }

    #[test]
    fn every_event_kind_round_trips_through_json() {
        for (i, kind) in every_kind().into_iter().enumerate() {
            let mut e = ev(i as u64 + 1, kind);
            e.flags = vec![Flag::Webhook, Flag::Cookie];
            e.note = Some("n".into());
            let text = serde_json::to_string(&e).unwrap();
            let back: Event = serde_json::from_str(&text).unwrap();
            // NaN != NaN: compare through the JSON form.
            assert_eq!(serde_json::to_string(&back).unwrap(), text, "kind {i}");
        }
    }

    #[test]
    fn special_numbers_have_string_forms() {
        let v = vec![Value::num(f64::NAN), Value::num(-0.0), Value::num(f64::INFINITY), Value::num(f64::NEG_INFINITY), Value::num(1.5)];
        let text = serde_json::to_string(&v).unwrap();
        assert_eq!(text, r#"[{"t":"num","v":"nan"},{"t":"num","v":"-0"},{"t":"num","v":"inf"},{"t":"num","v":"-inf"},{"t":"num","v":1.5}]"#);
        let back: Vec<Value> = serde_json::from_str(&text).unwrap();
        let Value::Num { v } = back[0] else { panic!() };
        assert!(v.is_nan());
        let Value::Num { v } = back[1] else { panic!() };
        assert!(v == 0.0 && v.is_sign_negative());
        assert_eq!(back[2], Value::num(f64::INFINITY));
        assert_eq!(back[3], Value::num(f64::NEG_INFINITY));
    }

    #[test]
    fn tags_and_unit_enums_are_snake_case() {
        let e = ev(1, EventKind::Spawn { how: SpawnHow::TaskSpawn, child: 2, func: Value::Nil, delay_s: None, args: vec![] });
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["kind"]["k"], "spawn");
        assert_eq!(j["kind"]["how"], "task_spawn");
        assert_eq!(j["cat"], "other");
        assert_eq!(serde_json::to_value(Flag::RemoteCode).unwrap(), "remote_code");
        assert_eq!(serde_json::to_value(ModeInfo::Sandbox { allow_network: false, fake_status: 200 }).unwrap()["t"], "sandbox");
        assert_eq!(serde_json::to_value(RunStateKind::Running).unwrap(), serde_json::json!({"t":"running"}));
        let c = serde_json::to_value(Callee::Builtin { name: "rawset".into() }).unwrap();
        assert_eq!(c["via"], "builtin");
        let pair = serde_json::to_value(Counters { quiet: vec![("math.floor".into(), 3)], ..Default::default() }).unwrap();
        assert_eq!(pair["quiet"][0], serde_json::json!(["math.floor", 3]));
    }
}
