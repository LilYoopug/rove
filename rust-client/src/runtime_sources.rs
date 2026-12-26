//! Bounded, provenance-preserving runtime metadata and pinned source loading.
//!
//! This module only loads checked-in metadata/builtin assets and admits an
//! already-prepared per-session script catalog. It does not authenticate,
//! normalize, or execute server bytecode.
use rove_client_core::{
    runtime_snapshot::{build_runtime_snapshot, RuntimeSnapshotMetadata},
    schema::Schema,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
};

const MAX_NODES: usize = 20_000;
const MAX_CATALOG_ENTRIES: usize = 16384;
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = crate::bytecode_format::MAX_BYTES;
const MAX_BUILTIN_ENTRIES: usize = 256;
const MAX_BUILTIN_BYTES: usize = 2 * 1024 * 1024;
const BYTECODE_PROVENANCE: &str = "pinned_builtin_luau_0_705";
const BYTECODE_COMMIT: &str = "93c83a46d7c6c1b040e58e82ef167340a7db1aef";
const PINNED_CLASS_PARENTS_JSON: &str = include_str!("../../runtime/class-parents-751.json");

static PINNED_CLASS_PARENTS_MAP: OnceLock<Arc<HashMap<String, String>>> = OnceLock::new();
static PINNED_CLASS_PARENTS_VALUE: OnceLock<Arc<Value>> = OnceLock::new();
static PINNED_BUILTIN_PLAYER_SCRIPTS: OnceLock<Arc<Value>> = OnceLock::new();

#[derive(Debug)]
pub enum RuntimeSourceError {
    Io(std::io::Error),
    Invalid(String),
}
impl std::fmt::Display for RuntimeSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid(e) => f.write_str(e),
        }
    }
}
impl std::error::Error for RuntimeSourceError {}
impl From<std::io::Error> for RuntimeSourceError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
type Result<T> = std::result::Result<T, RuntimeSourceError>;

struct ByteCounter(usize);
impl Write for ByteCounter {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    #[inline]
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[inline]
fn json_encoded_len(value: &Value) -> Result<usize> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value)
        .map_err(|e| RuntimeSourceError::Invalid(e.to_string()))?;
    Ok(counter.0)
}

/// The folder that makes a directory Rove's data root: the pinned
/// PlayerScripts bundle, with the API dump beside it.
pub const DATA_BUNDLE: &str = "vendor/roblox-player-scripts-751";

/// The three places Rove's data folder is looked for, in the order tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataRootSearch {
    /// `ROVE_DATA_ROOT`, when it is set (an installed app sets it).
    pub from_environment: Option<PathBuf>,
    /// `data/` beside the running program (a downloaded command-line build),
    /// when the program's own path can be read.
    pub beside_program: Option<PathBuf>,
    /// The source tree this binary was built from. It exists on the machine
    /// that built it and almost never on anyone else's.
    pub built_from: PathBuf,
}

impl DataRootSearch {
    /// The search this process does.
    pub fn for_this_process() -> Self {
        Self {
            from_environment: std::env::var_os("ROVE_DATA_ROOT")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            beside_program: std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.join("data"))),
            built_from: Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("workspace root parent of rust-client")
                .to_path_buf(),
        }
    }

    /// The first of the three that holds the data, or `None` when none does.
    pub fn find(&self) -> Option<&Path> {
        [
            self.from_environment.as_deref(),
            self.beside_program.as_deref(),
            Some(self.built_from.as_path()),
        ]
        .into_iter()
        .flatten()
        .find(|root| root.join(DATA_BUNDLE).is_dir())
    }

    /// What to tell the user when none of the three holds the data: what is
    /// missing, where it was looked for and how to fix it.
    pub fn missing_message(&self) -> String {
        let environment = match &self.from_environment {
            Some(root) => format!(
                "ROVE_DATA_ROOT is set to {}, and that folder has no {DATA_BUNDLE}",
                root.display()
            ),
            None => "ROVE_DATA_ROOT is not set".to_owned(),
        };
        let (beside, fix) = match &self.beside_program {
            Some(root) => (
                format!("there is no {}", root.join(DATA_BUNDLE).display()),
                format!(
                    "put the data folder that comes with Rove beside this program, so that {} exists",
                    root.join(DATA_BUNDLE).display()
                ),
            ),
            None => (
                "this program's own location could not be read".to_owned(),
                "put the data folder that comes with Rove beside this program".to_owned(),
            ),
        };
        format!(
            "Rove's data folder is missing, so scripts cannot run. It holds the Roblox \
             PlayerScripts this build is pinned to ({DATA_BUNDLE}). Rove looked in three \
             places: 1) the ROVE_DATA_ROOT setting: {environment}; 2) the data folder \
             beside this program: {beside}; 3) the source tree this program was built \
             from: there is no {}. To fix it, {fix}, or set ROVE_DATA_ROOT to a folder \
             that contains {DATA_BUNDLE}.",
            self.built_from.join(DATA_BUNDLE).display()
        )
    }
}

/// Where Rove's data files (the pinned PlayerScripts bundle and API dump)
/// live: `ROVE_DATA_ROOT` when it holds them (an installed app ships them
/// beside itself), then `data/` beside the program, then the source tree this
/// binary was built from. When none of the three holds them, the error says
/// so in plain words ([`DataRootSearch::missing_message`]).
///
/// Only a found folder is remembered, so a long-running program notices a
/// folder that was put in place after it started.
pub fn require_data_root() -> std::result::Result<&'static Path, String> {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    if let Some(root) = ROOT.get() {
        return Ok(root);
    }
    let search = DataRootSearch::for_this_process();
    match search.find() {
        Some(root) => Ok(ROOT.get_or_init(|| root.to_path_buf())),
        None => Err(search.missing_message()),
    }
}

/// [`require_data_root`] for callers that only build a path: when the data is
/// nowhere, this is the source tree the binary was built from (which then
/// does not exist). Anything that must have the data calls
/// [`require_data_root`] and reports its message.
pub fn data_root() -> &'static Path {
    static BUILT_FROM: OnceLock<PathBuf> = OnceLock::new();
    require_data_root().unwrap_or_else(|_| {
        BUILT_FROM.get_or_init(|| DataRootSearch::for_this_process().built_from)
    })
}

#[inline]
fn pinned_repo_root() -> &'static Path {
    data_root()
}

fn is_pinned_repo_root(repo_root: &Path) -> bool {
    let pinned = pinned_repo_root();
    // Callers name the pinned data by the source tree this binary was built
    // from; an installed app keeps the same data under `ROVE_DATA_ROOT`.
    let built_from = Path::new(env!("CARGO_MANIFEST_DIR")).parent();
    if repo_root == pinned || Some(repo_root) == built_from {
        return true;
    }
    static PINNED_CANONICAL: OnceLock<Option<PathBuf>> = OnceLock::new();
    let Some(pinned_canon) = PINNED_CANONICAL
        .get_or_init(|| fs::canonicalize(pinned).ok())
        .as_ref()
    else {
        return false;
    };
    if repo_root == pinned_canon.as_path() {
        return true;
    }
    fs::canonicalize(repo_root)
        .ok()
        .is_some_and(|candidate| candidate == *pinned_canon)
}

fn parse_class_parents_map(bytes: &[u8]) -> Result<HashMap<String, String>> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|e| RuntimeSourceError::Invalid(format!("invalid class-parent JSON: {e}")))?;
    let parents = root
        .get("parents")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid("class-parent file has no parents object".into())
        })?;
    let mut filtered = HashMap::with_capacity(parents.len());
    for (class, parent) in parents {
        if let Some(parent) = parent.as_str() {
            filtered.insert(class.clone(), parent.to_owned());
        }
    }
    filtered.shrink_to_fit();
    Ok(filtered)
}

/// Borrow the immutable pinned `runtime/class-parents-751.json` map with zero disk I/O
/// or per-call allocations after one-time initialization.
pub fn pinned_class_parents_map() -> &'static HashMap<String, String> {
    PINNED_CLASS_PARENTS_MAP
        .get_or_init(|| {
            Arc::new(
                parse_class_parents_map(PINNED_CLASS_PARENTS_JSON.as_bytes())
                    .expect("pinned runtime/class-parents-751.json must be valid"),
            )
        })
        .as_ref()
}

/// Return a cheap `Arc` handle to the cached pinned `class-parents-751` map.
pub fn pinned_class_parents_arc() -> Arc<HashMap<String, String>> {
    Arc::clone(PINNED_CLASS_PARENTS_MAP.get_or_init(|| {
        Arc::new(
            parse_class_parents_map(PINNED_CLASS_PARENTS_JSON.as_bytes())
                .expect("pinned runtime/class-parents-751.json must be valid"),
        )
    }))
}

/// Borrow the immutable pinned `runtime/class-parents-751.json` JSON object value.
pub fn pinned_class_parents_value() -> &'static Value {
    PINNED_CLASS_PARENTS_VALUE
        .get_or_init(|| {
            let map = pinned_class_parents_map();
            let mut object = Map::with_capacity(map.len());
            for (class, parent) in map {
                object.insert(class.clone(), Value::String(parent.clone()));
            }
            Arc::new(Value::Object(object))
        })
        .as_ref()
}

/// Return a cheap `Arc` handle to the cached pinned `class-parents-751` JSON object value.
pub fn pinned_class_parents_value_arc() -> Arc<Value> {
    let _ = pinned_class_parents_value();
    Arc::clone(
        PINNED_CLASS_PARENTS_VALUE
            .get()
            .expect("pinned class parents value initialized"),
    )
}

/// What to tell the user when the data folder was found at `root` but its
/// PlayerScripts cannot be loaded: a download that was only partly unpacked,
/// or a file that was changed or removed afterwards. `cause` is what the
/// loader hit, which on its own (often a bare "No such file or directory")
/// names neither the folder nor the fix.
fn damaged_data_message(root: &Path, cause: &RuntimeSourceError) -> String {
    format!(
        "Rove's data folder is incomplete or damaged, so scripts cannot run. The Roblox \
         PlayerScripts in {} could not be loaded: {cause}. To fix it, replace that folder \
         with the one that comes with Rove (unpack the download again), or set \
         ROVE_DATA_ROOT to a folder that contains a complete {DATA_BUNDLE}.",
        root.join(DATA_BUNDLE).display()
    )
}

/// Load and check the pinned PlayerScripts under a data root that was found.
/// A folder that is there but cannot be loaded is reported in plain words.
fn load_pinned_player_scripts_from(root: &Path) -> Result<Value> {
    load_builtin_player_scripts_from_disk(root)
        .map_err(|cause| RuntimeSourceError::Invalid(damaged_data_message(root, &cause)))
}

/// What a session with an engine needs from Rove's data folder, checked
/// before it signs in or connects: the folder is found and its pinned
/// PlayerScripts load and match their hashes. The error is the whole message
/// for the user. The loaded bundle is kept for the session, so asking first
/// costs nothing extra, and asking again is one pointer read.
pub fn require_engine_data() -> std::result::Result<(), String> {
    pinned_builtin_player_scripts()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Borrow the validated pinned `PlayerScripts` bundle cached in process memory.
pub fn pinned_builtin_player_scripts() -> Result<&'static Value> {
    if let Some(cached) = PINNED_BUILTIN_PLAYER_SCRIPTS.get() {
        return Ok(cached.as_ref());
    }
    // A missing data folder is named as such, never as a bare "No such file",
    // and so is one that is there but incomplete.
    let root = require_data_root().map_err(RuntimeSourceError::Invalid)?;
    let loaded = Arc::new(load_pinned_player_scripts_from(root)?);
    let _ = PINNED_BUILTIN_PLAYER_SCRIPTS.set(loaded);
    Ok(PINNED_BUILTIN_PLAYER_SCRIPTS
        .get()
        .expect("pinned builtin scripts initialized")
        .as_ref())
}

/// Return a cheap `Arc` handle to the validated pinned `PlayerScripts` bundle.
pub fn pinned_builtin_player_scripts_arc() -> Result<Arc<Value>> {
    let _ = pinned_builtin_player_scripts()?;
    Ok(Arc::clone(
        PINNED_BUILTIN_PLAYER_SCRIPTS
            .get()
            .expect("pinned builtin scripts initialized"),
    ))
}

/// Values supplied by one runtime owner. Optional fields remain omitted when unknown.
#[derive(Clone, Debug, Default)]
pub struct RuntimeSourceMetadata {
    pub job_id: Option<String>,
    pub local_player: Option<String>,
    pub initial_replication_complete: Option<bool>,
    pub class_parents: Option<Value>,
    pub defaults: Option<Value>,
    pub default_origins: Option<Value>,
    pub script_sources: Option<Value>,
    pub builtin_player_scripts: Option<Value>,
}

impl RuntimeSourceMetadata {
    /// Load facts that are pinned to this checkout and derive account identity only
    /// from an actual replicated Player.UserId property.
    pub fn load(
        repo_root: &Path,
        snapshot: &Value,
        user_id: Option<u64>,
        initial_replication_complete: Option<bool>,
        script_catalog: Option<&Value>,
        include_builtins: bool,
    ) -> Result<Self> {
        let mut metadata = Self {
            local_player: user_id
                .map(|id| resolve_local_player(snapshot, id))
                .transpose()?
                .flatten(),
            initial_replication_complete,
            class_parents: Some(load_class_parents(repo_root)?),
            // Python currently emits these as known-empty maps; do not invent
            // constructor values from incomplete packet state.
            defaults: Some(Value::Object(Map::new())),
            default_origins: Some(Value::Object(Map::new())),
            script_sources: script_catalog.map(validate_catalog).transpose()?,
            ..Self::default()
        };
        if include_builtins {
            metadata.builtin_player_scripts = Some(load_builtin_player_scripts(repo_root)?);
        }
        Ok(metadata)
    }

    pub fn build_snapshot(&self, schema: &Schema, data_snapshot: &Value) -> Result<Value> {
        let metadata = RuntimeSnapshotMetadata {
            job_id: self.job_id.as_deref(),
            local_player: self.local_player.as_deref(),
            initial_replication_complete: self.initial_replication_complete,
            class_parents: self.class_parents.as_ref(),
            defaults: self.defaults.as_ref(),
            default_origins: self.default_origins.as_ref(),
            script_sources: self.script_sources.as_ref(),
            builtin_player_scripts: self.builtin_player_scripts.as_ref(),
            ..RuntimeSnapshotMetadata::default()
        };
        build_runtime_snapshot(schema, data_snapshot, &metadata)
            .map_err(RuntimeSourceError::Invalid)
    }

    /// Refresh the pending initial-snapshot selection from a newer full world
    /// snapshot. This does not mutate an already-running VM; the owner should
    /// defer VM initialization until `local_player` is present. A missing
    /// match remains unknown.
    pub fn refresh_local_player(&mut self, snapshot: &Value, user_id: u64) -> Result<bool> {
        let current = resolve_local_player(snapshot, user_id)?;
        let changed = current != self.local_player;
        self.local_player = current;
        Ok(changed)
    }
}

/// Resolve only a unique, explicitly replicated Player.UserId match. No player
/// heuristic, display-name matching, or local-player fallback is performed.
pub fn resolve_local_player(snapshot: &Value, user_id: u64) -> Result<Option<String>> {
    let nodes = snapshot
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid("world snapshot nodes must be an array".into())
        })?;
    if nodes.len() > MAX_NODES {
        return invalid("world snapshot exceeds 20000 nodes");
    }
    let mut matches: Option<&str> = None;
    for node in nodes {
        let Some(object) = node.as_object() else {
            return invalid("world node must be an object");
        };
        if object.get("class_name").and_then(Value::as_str) != Some("Player") {
            continue;
        }
        let Some(properties) = object.get("properties").and_then(Value::as_object) else {
            continue;
        };
        let Some(actual) = properties.get("UserId").and_then(Value::as_u64) else {
            continue;
        };
        if actual == user_id {
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    RuntimeSourceError::Invalid("matching Player has no valid instance id".into())
                })?;
            if matches.is_some() {
                return invalid("multiple replicated Players match the issued UserId");
            }
            matches = Some(id);
        }
    }
    Ok(matches.map(str::to_owned))
}

pub fn load_class_parents(repo_root: &Path) -> Result<Value> {
    if is_pinned_repo_root(repo_root) {
        return Ok(pinned_class_parents_value().clone());
    }
    load_class_parents_from_disk(repo_root)
}

fn load_class_parents_from_disk(repo_root: &Path) -> Result<Value> {
    let path = repo_root.join("runtime/class-parents-751.json");
    let root: Value = read_json(&path)?;
    let parents = root
        .get("parents")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid("class-parent file has no parents object".into())
        })?;
    let mut filtered = Map::with_capacity(parents.len());
    for (class, parent) in parents {
        if let Some(parent) = parent.as_str() {
            filtered.insert(class.clone(), Value::String(parent.to_owned()));
        }
    }
    Ok(Value::Object(filtered))
}

/// Validate and clone an already-prepared catalog without changing any entry
/// fields. Missing catalog (`None`) remains unknown; explicit `{}` stays known-empty.
pub fn validate_catalog(value: &Value) -> Result<Value> {
    let entries = value
        .as_object()
        .ok_or_else(|| RuntimeSourceError::Invalid("script catalog must be an object".into()))?;
    if entries.len() > MAX_CATALOG_ENTRIES {
        return invalid("script catalog exceeds 16384 entries");
    }
    let mut bytes = 0usize;
    for (id, entry) in entries {
        if id.is_empty() || id.len() > 256 {
            return invalid("script catalog contains an invalid instance id");
        }
        let object = entry.as_object().ok_or_else(|| {
            RuntimeSourceError::Invalid("script catalog entry must be an object".into())
        })?;
        if object.get("source").is_some_and(|s| !s.is_string()) {
            return invalid("script source must be text when present");
        }
        if let Some(source) = object.get("source").and_then(Value::as_str) {
            if source.len() > MAX_SOURCE_BYTES {
                return invalid("script source exceeds 8 MiB");
            }
        }
        // Admitted bytecode is stored as raw bytes, so its hex text counts half.
        let hex = entry
            .get("bytecode_hex")
            .and_then(Value::as_str)
            .map_or(0, str::len);
        bytes = bytes.saturating_add(json_encoded_len(entry)?.saturating_sub(hex / 2));
        if bytes > MAX_CATALOG_BYTES {
            return invalid("script catalog exceeds 16 MiB");
        }
    }
    Ok(value.clone())
}

/// Bounded per-instance catalog cache. A changed input digest invalidates the
/// cached value; eviction is least-recently-used and never grows unbounded.
#[derive(Default)]
pub struct ScriptCatalogCache {
    entries: HashMap<String, (String, Value, usize)>,
    order: VecDeque<String>,
    bytes: usize,
}
impl ScriptCatalogCache {
    pub fn get_or_insert(&mut self, id: &str, input: &[u8], entry: Value) -> Result<&Value> {
        if id.is_empty() || id.len() > 256 {
            return invalid("invalid script instance id");
        }
        let digest = hex(&Sha256::digest(input));
        if self
            .entries
            .get(id)
            .is_some_and(|(old, _, _)| old == &digest)
        {
            self.touch(id);
            return Ok(&self.entries[id].1);
        }
        let size = json_encoded_len(&entry)?;
        if size > MAX_SOURCE_BYTES {
            return invalid("cached script entry exceeds 8 MiB");
        }
        if let Some((_, _, old)) = self.entries.remove(id) {
            self.bytes = self.bytes.saturating_sub(old);
        }
        if let Some(pos) = self.order.iter().position(|key| key == id) {
            self.order.remove(pos);
        }
        let mut evicted = false;
        while self.entries.len() >= MAX_CATALOG_ENTRIES
            || self.bytes.saturating_add(size) > MAX_CATALOG_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                return invalid("script catalog cache cannot fit entry");
            };
            if let Some((_, _, old_size)) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old_size);
                evicted = true;
            }
        }
        if evicted {
            self.reclaim_excess_capacity(self.entries.len() + 1);
        }
        self.bytes += size;
        let owned_id = id.to_owned();
        self.order.push_back(owned_id.clone());
        self.entries.insert(owned_id, (digest, entry, size));
        Ok(&self.entries[id].1)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to(0);
        self.order.clear();
        self.order.shrink_to(0);
        self.bytes = 0;
    }

    fn reclaim_excess_capacity(&mut self, next_len: usize) {
        let min_cap = next_len.max(16);
        if self.entries.capacity() > min_cap.saturating_mul(4) {
            self.entries.shrink_to(min_cap);
        }
        if self.order.capacity() > min_cap.saturating_mul(4) {
            self.order.shrink_to(min_cap);
        }
    }

    fn touch(&mut self, id: &str) {
        if self.order.back().is_some_and(|key| key == id) {
            return;
        }
        if let Some(pos) = self.order.iter().position(|key| key == id) {
            if let Some(existing) = self.order.remove(pos) {
                self.order.push_back(existing);
                return;
            }
        }
        self.order.push_back(id.to_owned());
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn estimated_bytes(&self) -> usize {
        self.bytes
    }
}

/// Load the pinned client-owned PlayerScripts, checking manifests and hashes
/// before exposing any source or bytecode. Cached in `OnceLock` for the pinned
/// repository root so repeated sessions and validations perform zero disk I/O.
/// True when `value` is exactly the pinned builtin bundle. Compares against
/// the cached copy instead of cloning it.
pub fn builtin_player_scripts_match(repo_root: &Path, value: &Value) -> Result<bool> {
    if is_pinned_repo_root(repo_root) {
        return Ok(pinned_builtin_player_scripts()? == value);
    }
    Ok(&load_builtin_player_scripts_from_disk(repo_root)? == value)
}

/// True when `item` is one entry of the pinned builtin bundle (no clone).
pub fn builtin_player_script_contains(repo_root: &Path, item: &Value) -> Result<bool> {
    let contains = |bundle: &Value| {
        bundle
            .as_array()
            .is_some_and(|entries| entries.iter().any(|e| e == item))
    };
    if is_pinned_repo_root(repo_root) {
        return Ok(contains(pinned_builtin_player_scripts()?));
    }
    Ok(contains(&load_builtin_player_scripts_from_disk(repo_root)?))
}

pub fn load_builtin_player_scripts(repo_root: &Path) -> Result<Value> {
    if is_pinned_repo_root(repo_root) {
        return pinned_builtin_player_scripts().cloned();
    }
    load_builtin_player_scripts_from_disk(repo_root)
}

fn load_builtin_player_scripts_from_disk(repo_root: &Path) -> Result<Value> {
    let bundle = repo_root.join("vendor/roblox-player-scripts-751");
    let canonical_bundle = bundle.canonicalize()?;
    let provenance: Value = read_json(&bundle.join("provenance.json"))?;
    let bytecode_manifest: Value = read_json(&bundle.join("bytecode-v6-manifest.json"))?;
    let compiler = bytecode_manifest
        .get("compiler")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid(
                "builtin bytecode manifest lacks compiler provenance".into(),
            )
        })?;
    if bytecode_manifest.get("format").and_then(Value::as_str) != Some("luau-bytecode-fixtures-v1")
        || compiler.get("name").and_then(Value::as_str) != Some("Luau")
        || compiler.get("tag").and_then(Value::as_str) != Some("0.705")
        || compiler.get("commit").and_then(Value::as_str) != Some(BYTECODE_COMMIT)
        || compiler.get("arguments") != Some(&json!(["--binary", "-O1", "-g1"]))
    {
        return invalid("builtin bytecode compiler provenance differs from its pin");
    }
    let file_rows = provenance
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid("builtin source manifest has no file table".into())
        })?;
    let bc_rows = bytecode_manifest
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RuntimeSourceError::Invalid("builtin bytecode manifest has no file table".into())
        })?;
    let mut compiled = HashMap::with_capacity(bc_rows.len());
    for row in bc_rows {
        let path = row
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| RuntimeSourceError::Invalid("invalid bytecode manifest path".into()))?;
        if compiled.insert(path, row).is_some() {
            return invalid("builtin bytecode manifest contains duplicate paths");
        }
    }
    let mut files = HashMap::with_capacity(file_rows.len());
    let mut lua_file_count = 0usize;
    for row in file_rows {
        let relative = row
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| RuntimeSourceError::Invalid("invalid builtin source path".into()))?;
        let path = safe_bundle_path(&bundle, &canonical_bundle, relative)?;
        let raw = fs::read(path)?;
        let expected = row.get("sha256").and_then(Value::as_str).ok_or_else(|| {
            RuntimeSourceError::Invalid("source manifest entry lacks hash".into())
        })?;
        let digest = hex(&Sha256::digest(&raw));
        if digest != expected {
            return invalid("builtin source differs from its pinned source hash");
        }
        let text = String::from_utf8(raw)
            .map_err(|_| RuntimeSourceError::Invalid("builtin source is not UTF-8".into()))?;
        if relative.ends_with(".lua") {
            lua_file_count += 1;
        }
        files.insert(relative.to_owned(), (text, digest));
    }
    if lua_file_count != compiled.len()
        || files
            .keys()
            .filter(|p| p.ends_with(".lua"))
            .any(|p| !compiled.contains_key(p.as_str()))
    {
        return invalid("builtin bytecode manifest does not exactly cover Lua sources");
    }
    let topology = topology_roots(&bundle)?;
    let mut nodes: HashMap<Vec<String>, Value> = HashMap::with_capacity(lua_file_count * 2);
    let mut total = 0usize;
    for (path, (source, source_sha256)) in &files {
        if !path.ends_with(".lua") {
            continue;
        }
        let parts: Vec<String> = Path::new(path)
            .components()
            .skip(1)
            .map(|part| part.as_os_str().to_string_lossy().to_string())
            .collect();
        let names: Vec<String> = parts
            .iter()
            .map(|part| {
                let stem = part.strip_suffix(".lua").unwrap_or(part);
                stem.strip_suffix(".module").unwrap_or(stem).to_owned()
            })
            .collect();
        if names.is_empty() || names.len() > 16 {
            return invalid("builtin script path depth is invalid");
        }
        for depth in 1..names.len() {
            nodes
                .entry(names[..depth].to_vec())
                .or_insert_with(|| json!({"class_name":"Folder"}));
        }
        let class_name = if names.len() == 1 {
            topology
                .get(&names[0])
                .map(String::as_str)
                .unwrap_or("ModuleScript")
        } else {
            "ModuleScript"
        };
        let mut node = json!({
            "class_name": class_name,
            "source": source,
            "repository_path": format!("scripts/PlayerScripts/{path}"),
            "source_sha256": source_sha256,
        });
        let bc = compiled[path.as_str()]
            .as_object()
            .expect("validated manifest row");
        if bc.get("source_sha256").and_then(Value::as_str) != Some(source_sha256.as_str()) {
            return invalid("builtin bytecode source hash mismatch");
        }
        let bc_path = bc
            .get("bytecode_path")
            .and_then(Value::as_str)
            .ok_or_else(|| RuntimeSourceError::Invalid("builtin bytecode path missing".into()))?;
        let bytecode = fs::read(safe_bundle_path(&bundle, &canonical_bundle, bc_path)?)?;
        if hex(&Sha256::digest(&bytecode))
            != bc
                .get("bytecode_sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
            || bc.get("bytecode_size").and_then(Value::as_u64) != Some(bytecode.len() as u64)
            || bytecode.len() < 2
            || bytecode[0] != 6
            || bytecode[1] != 3
            || bc.get("bytecode_version").and_then(Value::as_u64) != Some(6)
            || bc.get("type_version").and_then(Value::as_u64) != Some(3)
        {
            return invalid("builtin bytecode differs from its pinned compiler output");
        }
        node["bytecode_hex"] = Value::String(hex(&bytecode));
        node["bytecode_sha256"] = bc["bytecode_sha256"].clone();
        node["bytecode_version"] = json!(6);
        node["bytecode_type_version"] = json!(3);
        node["bytecode_provenance"] = json!(BYTECODE_PROVENANCE);
        node["bytecode_compiler_commit"] = json!(BYTECODE_COMMIT);
        total = total.saturating_add(json_encoded_len(&node)?);
        if nodes.len() >= MAX_BUILTIN_ENTRIES || total > MAX_BUILTIN_BYTES {
            return invalid("builtin PlayerScripts bundle exceeds native limits");
        }
        nodes.insert(names, node);
    }
    if nodes.len() > MAX_BUILTIN_ENTRIES {
        return invalid("builtin PlayerScripts bundle exceeds native entry limit");
    }
    let mut entries: Vec<_> = nodes.into_iter().collect();
    entries.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then(a.0.cmp(&b.0)));
    Ok(Value::Array(
        entries
            .into_iter()
            .map(|(path, mut node)| {
                node["path"] = json!(path);
                node
            })
            .collect(),
    ))
}

fn topology_roots(bundle: &Path) -> Result<HashMap<String, String>> {
    let mut result = HashMap::new();
    for file in ["PlayerScriptsCommon.rbxp", "PlayerScriptsLoader.rbxp"] {
        let tree: Value = read_json5_trailing_commas(&bundle.join(file))?;
        let current = &tree["instanceHierarchy"]["tree"]["StarterPlayer"]["StarterPlayerScripts"];
        if !current.is_object() {
            return invalid("builtin topology lacks StarterPlayerScripts");
        }
        for (name, value) in current.as_object().unwrap() {
            if let Some(class) = value.get("$className").and_then(Value::as_str) {
                result.insert(name.clone(), class.to_owned());
            }
        }
    }
    Ok(result)
}
fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path)?)
        .map_err(|e| RuntimeSourceError::Invalid(format!("invalid JSON {}: {e}", path.display())))
}
fn read_json5_trailing_commas(path: &Path) -> Result<Value> {
    let bytes = fs::read(path)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| RuntimeSourceError::Invalid("builtin topology is not UTF-8".into()))?;
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let (mut quoted, mut escaped) = (false, false);
    while let Some(ch) = chars.next() {
        if quoted {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
            out.push(ch);
        } else if ch == ',' {
            let mut lookahead = chars.clone();
            while lookahead.peek().is_some_and(|c| c.is_whitespace()) {
                lookahead.next();
            }
            if !matches!(lookahead.peek(), Some('}') | Some(']')) {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    serde_json::from_str(&out)
        .map_err(|e| RuntimeSourceError::Invalid(format!("invalid JSON {}: {e}", path.display())))
}
fn safe_bundle_path(bundle: &Path, canonical_bundle: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return invalid("invalid builtin asset path");
    }
    let path = bundle.join(rel).canonicalize()?;
    if !path.starts_with(canonical_bundle) {
        return invalid("builtin asset escapes its pinned bundle");
    }
    Ok(path)
}
fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 15) as usize] as char);
    }
    out
}
fn invalid<T>(message: &str) -> Result<T> {
    Err(RuntimeSourceError::Invalid(message.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> PathBuf {
        std::env::var_os("RCR_TEST_PROJECT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .to_path_buf()
            })
    }
    /// A scratch folder for one test, removed when the test ends.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("rove-data-root-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        /// A folder that could be the data root; `with_data` puts the
        /// PlayerScripts bundle folder in it.
        fn candidate(&self, name: &str, with_data: bool) -> PathBuf {
            let root = self.0.join(name);
            fs::create_dir_all(&root).unwrap();
            if with_data {
                fs::create_dir_all(root.join(DATA_BUNDLE)).unwrap();
            }
            root
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn data_root_is_looked_for_in_three_places_in_order() {
        let scratch = Scratch::new("order");
        let case = |name: &str, environment: bool, beside: bool, built: bool| DataRootSearch {
            from_environment: Some(scratch.candidate(&format!("{name}/env"), environment)),
            beside_program: Some(scratch.candidate(&format!("{name}/program/data"), beside)),
            built_from: scratch.candidate(&format!("{name}/source"), built),
        };
        // ROVE_DATA_ROOT wins, then data/ beside the program, then the source tree.
        let all = case("all", true, true, true);
        assert_eq!(all.find(), all.from_environment.as_deref());
        let no_environment = case("no-environment", false, true, true);
        assert_eq!(no_environment.find(), no_environment.beside_program.as_deref());
        let only_source = case("only-source", false, false, true);
        assert_eq!(only_source.find(), Some(only_source.built_from.as_path()));
        // An unset ROVE_DATA_ROOT, or a program whose own path is unknown, is
        // skipped; the places after it are still tried.
        let unset = DataRootSearch { from_environment: None, ..case("unset", false, true, true) };
        assert_eq!(unset.find(), unset.beside_program.as_deref());
        let unknown = DataRootSearch {
            from_environment: None,
            beside_program: None,
            ..case("unknown", false, false, true)
        };
        assert_eq!(unknown.find(), Some(unknown.built_from.as_path()));
        // A file where the bundle folder should be is not the data.
        let file = case("file", false, false, false);
        fs::create_dir_all(file.built_from.join("vendor")).unwrap();
        fs::write(file.built_from.join(DATA_BUNDLE), b"").unwrap();
        assert_eq!(file.find(), None);
        assert_eq!(case("none", false, false, false).find(), None);
    }

    #[test]
    fn a_missing_data_root_is_explained_in_plain_words() {
        let search = DataRootSearch {
            from_environment: None,
            beside_program: Some(PathBuf::from("/opt/rove/data")),
            built_from: PathBuf::from("/work/src"),
        };
        assert_eq!(search.find(), None);
        let beside = Path::new("/opt/rove/data").join(DATA_BUNDLE).display().to_string();
        let source = Path::new("/work/src").join(DATA_BUNDLE).display().to_string();
        let message = search.missing_message();
        // What is missing, first.
        assert!(
            message.starts_with("Rove's data folder is missing, so scripts cannot run."),
            "{message}"
        );
        // Then the three places, in the order they are tried, then both fixes.
        let expected = [
            "1) the ROVE_DATA_ROOT setting: ROVE_DATA_ROOT is not set;".to_owned(),
            format!("2) the data folder beside this program: there is no {beside};"),
            format!("3) the source tree this program was built from: there is no {source}."),
            format!(
                "To fix it, put the data folder that comes with Rove beside this program, \
                 so that {beside} exists,"
            ),
            format!("or set ROVE_DATA_ROOT to a folder that contains {DATA_BUNDLE}."),
        ];
        let mut at = 0;
        for part in &expected {
            let found = message[at..]
                .find(part.as_str())
                .unwrap_or_else(|| panic!("{part:?} is missing or out of order in {message:?}"));
            at += found + part.len();
        }
        assert_eq!(at, message.len(), "{message}");
        // One line (it is a JSON error and a log line), and never the bare
        // operating-system error this used to surface as.
        assert!(!message.contains('\n') && !message.contains("os error"), "{message}");

        // A ROVE_DATA_ROOT that is set but holds no data is named with its value.
        let wrong = DataRootSearch {
            from_environment: Some(PathBuf::from("/srv/elsewhere")),
            ..search.clone()
        };
        assert!(
            wrong.missing_message().contains(&format!(
                "1) the ROVE_DATA_ROOT setting: ROVE_DATA_ROOT is set to /srv/elsewhere, \
                 and that folder has no {DATA_BUNDLE};"
            )),
            "{}",
            wrong.missing_message()
        );
        // A program that cannot read its own location says so.
        let unknown = DataRootSearch { beside_program: None, ..search };
        let message = unknown.missing_message();
        assert!(
            message.contains(
                "2) the data folder beside this program: this program's own location could not be read;"
            ) && message.contains(
                "To fix it, put the data folder that comes with Rove beside this program, or set ROVE_DATA_ROOT"
            ),
            "{message}"
        );
    }

    #[test]
    fn this_build_finds_its_data_and_loads_the_pinned_bundle_from_it() {
        let found = require_data_root().expect("a build run from its source tree has its data");
        assert!(found.join(DATA_BUNDLE).is_dir());
        assert_eq!(data_root(), found);
        assert!(pinned_builtin_player_scripts().is_ok());
        // The check a session makes before it signs in passes too.
        assert_eq!(require_engine_data(), Ok(()));
    }

    /// Copy the bundle folder `from` into `to`, without the two API dumps,
    /// which the PlayerScripts loader never reads.
    fn copy_bundle(from: &Path, to: &Path) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == "API-Dump.json" || name == "Full-API-Dump.json" {
                continue;
            }
            let target = to.join(&name);
            if entry.file_type().unwrap().is_dir() {
                fs::create_dir_all(&target).unwrap();
                copy_bundle(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap();
            }
        }
    }

    #[test]
    fn a_data_folder_that_is_there_but_incomplete_is_explained_in_plain_words() {
        let scratch = Scratch::new("damaged");
        let opening = "Rove's data folder is incomplete or damaged, so scripts cannot run.";
        let fix = format!(
            "To fix it, replace that folder with the one that comes with Rove (unpack the \
             download again), or set ROVE_DATA_ROOT to a folder that contains a complete \
             {DATA_BUNDLE}."
        );
        let refused = |root: &Path| {
            let message = load_pinned_player_scripts_from(root)
                .expect_err("a damaged data folder must not load")
                .to_string();
            let folder = root.join(DATA_BUNDLE).display().to_string();
            assert!(message.starts_with(opening), "{message}");
            assert!(
                message.contains(&format!(
                    "The Roblox PlayerScripts in {folder} could not be loaded: "
                )),
                "{message}"
            );
            assert!(message.ends_with(&fix), "{message}");
            assert!(!message.contains('\n'), "{message}");
            message
        };

        // A download unpacked only in part: the bundle folder is there with
        // nothing in it. The search accepts it, so only loading can tell.
        let empty = scratch.candidate("empty/data", true);
        let search = DataRootSearch {
            from_environment: None,
            beside_program: Some(empty.clone()),
            built_from: scratch.candidate("empty/source", false),
        };
        assert_eq!(search.find(), Some(empty.as_path()));
        refused(&empty);

        // A whole copy with no source tree around it, which is what a
        // download holds, loads and is the pinned bundle.
        let whole = scratch.candidate("whole/data", true);
        copy_bundle(&root().join(DATA_BUNDLE), &whole.join(DATA_BUNDLE));
        assert_eq!(
            load_pinned_player_scripts_from(&whole).expect("a whole copy loads"),
            load_builtin_player_scripts_from_disk(&root()).unwrap()
        );

        // One script changed after unpacking: refused, with the reason.
        let script = whole
            .join(DATA_BUNDLE)
            .join("StarterPlayerScripts/PlayerModule.module.lua");
        let mut text = fs::read(&script).unwrap();
        text.extend_from_slice(b"\n-- changed\n");
        fs::write(&script, text).unwrap();
        let message = refused(&whole);
        assert!(
            message.contains("builtin source differs from its pinned source hash"),
            "{message}"
        );

        // One script removed.
        fs::remove_file(&script).unwrap();
        refused(&whole);
    }

    #[test]
    fn local_player_uses_unique_userid_and_missing_is_unknown() {
        let snapshot = json!({"nodes":[{"id":"game","class_name":"DataModel"},{"id":"p:7","class_name":"Player","properties":{"UserId":42}}]});
        assert_eq!(
            resolve_local_player(&snapshot, 42).unwrap().as_deref(),
            Some("p:7")
        );
        assert_eq!(resolve_local_player(&snapshot, 12).unwrap(), None);
        let duplicate = json!({"nodes":[{"id":"a","class_name":"Player","properties":{"UserId":42}},{"id":"b","class_name":"Player","properties":{"UserId":42}}]});
        assert!(resolve_local_player(&duplicate, 42).is_err());
    }
    #[test]
    fn pending_metadata_refreshes_only_from_a_unique_owned_player() {
        let mut metadata = RuntimeSourceMetadata::default();
        let waiting = json!({"nodes":[]});
        assert!(!metadata.refresh_local_player(&waiting, 42).unwrap());
        let arrived =
            json!({"nodes":[{"id":"p:7","class_name":"Player","properties":{"UserId":42}}]});
        assert!(metadata.refresh_local_player(&arrived, 42).unwrap());
        assert_eq!(metadata.local_player.as_deref(), Some("p:7"));
    }
    #[test]
    fn catalog_preserves_unknown_known_empty_and_provenance() {
        assert!(validate_catalog(&json!({}))
            .unwrap()
            .as_object()
            .unwrap()
            .is_empty());
        let catalog =
            json!({"2:3":{"source":"print('ok')","provenance":"received_source","reason":"known"}});
        assert_eq!(validate_catalog(&catalog).unwrap(), catalog);
        assert!(
            validate_catalog(&json!({"id":{"source":"x".repeat(MAX_SOURCE_BYTES+1)}})).is_err()
        );
    }
    #[test]
    fn cache_invalidates_and_stays_bounded() {
        let mut cache = ScriptCatalogCache::default();
        assert_eq!(
            cache
                .get_or_insert("x", b"a", json!({"source":"a"}))
                .unwrap(),
            &json!({"source":"a"})
        );
        assert_eq!(
            cache
                .get_or_insert("x", b"b", json!({"source":"b"}))
                .unwrap(),
            &json!({"source":"b"})
        );
        assert_eq!(cache.len(), 1);
    }
    #[test]
    fn checked_in_metadata_and_builtin_bundle_load() {
        assert!(
            load_class_parents(&root())
                .unwrap()
                .as_object()
                .unwrap()
                .len()
                > 100
        );
        let bundle = load_builtin_player_scripts(&root()).unwrap();
        assert!(!bundle.as_array().unwrap().is_empty());
        for entry in bundle.as_array().unwrap() {
            if entry.get("bytecode_hex").is_some() {
                assert_eq!(entry["bytecode_provenance"], BYTECODE_PROVENANCE);
            }
        }
    }

    #[test]
    fn pinned_catalog_caches_match_uncached_disk_loads_and_share_pointers() {
        let repo = root();
        let disk_parents = load_class_parents_from_disk(&repo).unwrap();
        let cached_parents_val = pinned_class_parents_value();
        assert_eq!(cached_parents_val, &disk_parents);
        assert_eq!(&load_class_parents(&repo).unwrap(), cached_parents_val);
        assert!(std::ptr::eq(
            pinned_class_parents_map(),
            pinned_class_parents_map()
        ));
        assert!(Arc::ptr_eq(
            &pinned_class_parents_arc(),
            &pinned_class_parents_arc()
        ));
        assert!(Arc::ptr_eq(
            &pinned_class_parents_value_arc(),
            &pinned_class_parents_value_arc()
        ));

        let parents_map = pinned_class_parents_map();
        assert_eq!(parents_map.len(), disk_parents.as_object().unwrap().len());
        for (class, parent) in disk_parents.as_object().unwrap() {
            assert_eq!(parents_map.get(class).map(String::as_str), parent.as_str());
        }

        let disk_builtins = load_builtin_player_scripts_from_disk(&repo).unwrap();
        let cached_builtins = pinned_builtin_player_scripts().unwrap();
        assert_eq!(cached_builtins, &disk_builtins);
        assert!(std::ptr::eq(
            cached_builtins,
            pinned_builtin_player_scripts().unwrap()
        ));
        assert_eq!(
            &load_builtin_player_scripts(&repo).unwrap(),
            cached_builtins
        );

        let missing = repo.join("__nonexistent_rove_repo_root__");
        assert!(load_class_parents(&missing).is_err());
        assert!(load_builtin_player_scripts(&missing).is_err());
    }

    #[test]
    fn byte_counter_matches_to_vec_and_script_cache_reclaims_capacity() {
        let sample = json!({
            "source": "local x = 'hello\\nworld\\t\"quoted\"'\nreturn x",
            "provenance": "received_source",
            "nested": [1, 2, true, null, {"unicode": "é"}]
        });
        assert_eq!(
            json_encoded_len(&sample).unwrap(),
            serde_json::to_vec(&sample).unwrap().len()
        );

        let mut cache = ScriptCatalogCache::default();
        for i in 0..200 {
            let id = format!("s:{i}");
            cache
                .get_or_insert(&id, id.as_bytes(), json!({"source": "return 1"}))
                .unwrap();
        }
        assert_eq!(cache.len(), 200);
        let peak_entries_cap = cache.entries.capacity();
        assert!(peak_entries_cap >= 200);

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.estimated_bytes(), 0);
        assert_eq!(cache.entries.capacity(), 0);
        assert_eq!(cache.order.capacity(), 0);
    }
}
