//! The `.lua` reconstruction (DESIGN §13, `SPEC.md`). Pure: no Lua state,
//! no World, no I/O.
//!
//! Skeleton version: the interface only. The reconstructor builder (#2)
//! owns this module and fills it in on its own branch.
use super::model::EnvLog;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadsMode {
    None,
    #[default]
    First,
    All,
}

#[derive(Clone, Debug)]
pub struct LuaOptions {
    pub reads: ReadsMode,
    pub max_statements: usize,
    pub max_bytes: usize,
    pub date_utc: String,
    pub executor_names: Vec<String>,
    /// Line 2 `do return end -- Rove: this file is a log; delete this line to run it`.
    pub guard: bool,
}

impl Default for LuaOptions {
    fn default() -> Self {
        Self {
            reads: ReadsMode::First,
            max_statements: 20_000,
            max_bytes: 4 << 20,
            date_utc: String::new(),
            executor_names: Vec::new(),
            guard: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LuaOutput {
    pub text: String,
    /// (line in `text`, event seq)
    pub line_map: Vec<(u32, u64)>,
    pub complete: bool,
    pub cut_at_seq: Option<u64>,
    pub fallback_used: bool,
}

pub fn render(log: &EnvLog, opts: &LuaOptions) -> LuaOutput {
    let _ = (log, opts);
    LuaOutput { text: "-- Rove env log (renderer not built yet)\n".into(), line_map: Vec::new(), complete: true, cut_at_seq: None, fallback_used: false }
}

pub fn render_text(log: &EnvLog) -> String {
    super::text_out::render(log)
}

pub fn render_json(log: &EnvLog) -> String {
    super::json_out::render(log)
}
