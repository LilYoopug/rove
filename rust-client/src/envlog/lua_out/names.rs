//! Local names: chosen from what a value holds (service and instance names,
//! call results), sanitised to identifiers, never a keyword, a global the
//! script or Luau uses, an executor name or a parameter name, and unique in
//! the whole file (so no binding ever shadows another).

use std::collections::{HashMap, HashSet};

use super::literal::{is_ident, is_keyword};

/// Globals of Luau and Roblox that a name must never shadow.
pub const STD_GLOBALS: &[&str] = &[
    "game", "workspace", "Workspace", "script", "plugin", "shared", "_G", "_VERSION", "_ENV", "print", "warn", "error",
    "pcall", "xpcall", "ypcall", "assert", "select", "type", "typeof", "tostring", "tonumber", "pairs", "ipairs", "next",
    "rawget", "rawset", "rawequal", "rawlen", "setmetatable", "getmetatable", "unpack", "require", "tick", "time",
    "wait", "delay", "spawn", "elapsedTime", "ElapsedTime", "UserSettings", "settings", "version", "Version", "newproxy",
    "gcinfo", "collectgarbage", "loadstring", "getfenv", "setfenv", "task", "string", "math", "table", "coroutine",
    "bit32", "utf8", "buffer", "os", "debug", "vector", "integer", "Enum", "Instance", "Vector3", "Vector2",
    "Vector3int16", "Vector2int16", "CFrame", "Color3", "BrickColor", "UDim", "UDim2", "Rect", "Ray", "NumberRange",
    "NumberSequence", "NumberSequenceKeypoint", "ColorSequence", "ColorSequenceKeypoint", "TweenInfo", "Random",
    "DateTime", "Region3", "Region3int16", "Font", "PhysicalProperties", "RaycastParams", "OverlapParams", "Faces",
    "Axes", "PathWaypoint", "CatalogSearchParams", "Content", "SharedTable", "FloatCurveKey", "RotationCurveKey",
    "CellId", "DockWidgetPluginGuiInfo", "SecurityCapabilities", "Path2DControlPoint", "Drawing", "R", "_", "self",
    "getgenv", "getrenv", "request", "http", "syn", "crypt", "base64", "WebSocket", "cache", "fs", "filesystem",
];

pub struct Namer {
    reserved: HashSet<String>,
    used: HashSet<String>,
    next_suffix: HashMap<String, u32>,
}

impl Namer {
    pub fn new<'a>(extra: impl IntoIterator<Item = &'a str>) -> Self {
        let mut reserved: HashSet<String> = STD_GLOBALS.iter().map(|s| s.to_string()).collect();
        for s in extra {
            reserved.insert(s.to_string());
        }
        Self { reserved, used: HashSet::new(), next_suffix: HashMap::new() }
    }

    pub fn is_taken(&self, s: &str) -> bool {
        self.reserved.contains(s) || self.used.contains(s) || is_keyword(s)
    }

    /// A fresh unique identifier based on `hint`.
    pub fn alloc(&mut self, hint: &str) -> String {
        let base = sanitize(hint);
        let base = if base.is_empty() { "value".to_string() } else { base };
        if !self.is_taken(&base) {
            self.used.insert(base.clone());
            return base;
        }
        let n = self.next_suffix.entry(base.clone()).or_insert(1);
        loop {
            *n += 1;
            let cand = format!("{base}_{n}");
            if !self.reserved.contains(&cand) && !self.used.contains(&cand) {
                self.used.insert(cand.clone());
                return cand;
            }
        }
    }
}

/// Turn any text into an identifier-ish name: words joined in camel case,
/// at most 32 characters, never starting with a digit. May return "".
pub fn sanitize(hint: &str) -> String {
    let mut out = String::new();
    let mut upper_next = false;
    for c in hint.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            if upper_next && !out.is_empty() {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
            upper_next = false;
        } else {
            upper_next = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    if out.as_bytes().first().is_some_and(|b| b.is_ascii_digit()) {
        out.insert(0, '_');
        out.truncate(32);
    }
    if is_keyword(&out) {
        out.push('_');
    }
    debug_assert!(out.is_empty() || is_ident(&out) || out.ends_with('_'));
    out
}

/// `GetChildren` -> `children`, `FireServer` -> `fireServer`.
pub fn lower_first(s: &str) -> String {
    let s = s.strip_prefix("Get").filter(|r| r.chars().next().is_some_and(|c| c.is_ascii_uppercase())).unwrap_or(s);
    let s = s.strip_prefix("get").filter(|r| r.chars().next().is_some_and(|c| c.is_ascii_alphabetic())).unwrap_or(s);
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A name hint for the result of calling `name` (an executor function,
/// builtin or method).
pub fn call_hint(name: &str) -> Option<&'static str> {
    let last = name.rsplit('.').next().unwrap_or(name);
    Some(match last {
        "getgenv" => "genv",
        "getrenv" => "renv",
        "getsenv" => "senv",
        "getfenv" => "env",
        "HttpGet" | "httpget" | "HttpGetAsync" | "GetAsync" => "body",
        "request" | "http_request" | "HttpPost" | "httppost" | "PostAsync" | "RequestAsync" => "response",
        "loadstring" | "loadfile" | "load" => "chunk",
        "readfile" => "content",
        "listfiles" => "files",
        "JSONDecode" => "data",
        "JSONEncode" => "json",
        "getrawmetatable" | "getmetatable" => "mt",
        "hookfunction" | "replaceclosure" => "original",
        "hookmetamethod" => "old",
        "newcclosure" => "wrapped",
        "clonefunction" | "clonefunc" => "copy",
        "cloneref" => "ref",
        "getnamecallmethod" => "method",
        "getconnections" => "connections",
        "getgc" => "gc",
        "getreg" | "getregistry" => "registry",
        "getinstances" => "instances",
        "getnilinstances" => "nilInstances",
        "getscripts" => "scripts",
        "getloadedmodules" => "modules",
        "gethui" | "get_hidden_gui" => "hui",
        "gethwid" => "hwid",
        "identifyexecutor" | "getexecutorname" => "executor",
        "GetChildren" => "children",
        "GetDescendants" => "descendants",
        "GetPlayers" => "players",
        "InvokeServer" => "reply",
        "Raycast" => "result",
        "Clone" => "clone",
        "WebSocket.connect" | "connect" => "socket",
        "getclipboard" => "clipboard",
        "base64encode" | "base64_encode" | "encode" => "encoded",
        "base64decode" | "base64_decode" | "decode" => "decoded",
        "GetObjects" => "objects",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_and_dedupes() {
        let mut n = Namer::new(["request"]);
        assert_eq!(n.alloc("Players"), "Players");
        assert_eq!(n.alloc("Players"), "Players_2");
        assert_eq!(n.alloc("end"), "end_");
        assert_eq!(n.alloc("1st part"), "_1stPart");
        assert_eq!(n.alloc("request"), "request_2");
        assert_eq!(n.alloc("game"), "game_2");
        assert_eq!(n.alloc("???"), "value");
        assert_eq!(lower_first("GetChildren"), "children");
        assert_eq!(lower_first("FireServer"), "fireServer");
    }
}
