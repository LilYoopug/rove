//! The env logger's pure core: the event schema, the builder that applies
//! caps and flags, redaction and classification, and the three renderers
//! (`.lua` reconstruction, plain text, JSON). Nothing here touches a Lua
//! state, the World or I/O; the engine hooks (`rust_host::envlog`) produce
//! `model::Value`s and push `model::Event`s into an `EnvLogBuilder`.
//!
//! Design and contracts: ~/relcheck/envlog/DESIGN.md (§4 schema, §7
//! redaction, §8 caps, §13 reconstructor interface).
pub mod model;
pub mod builder;
pub mod classify;
pub mod redact;
pub mod lua_out;
pub mod text_out;
pub mod json_out;
pub mod crypto;
pub mod doc;
pub mod spill;
pub mod insights;
#[cfg(test)]
mod corpus;

pub use lua_out::{render, LuaOptions, LuaOutput};
