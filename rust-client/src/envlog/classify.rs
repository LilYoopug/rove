//! Categories, URL classes and flags (DESIGN §4.2, §7.4, §7.5). Pure.
//!
//! Skeleton version: the real signatures with simple bodies. The
//! reconstructor builder (#2) owns this file and completes the rules.
use super::model::*;

/// The event's category (§4.2).
pub fn category(kind: &EventKind) -> Category {
    match kind {
        EventKind::GlobalRead { .. }
        | EventKind::ImportRead { .. }
        | EventKind::GlobalWrite { .. }
        | EventKind::EnvRead { .. }
        | EventKind::EnvWrite { .. }
        | EventKind::Iterate { .. } => Category::Globals,
        EventKind::Index { .. } | EventKind::NewIndex { .. } => Category::GameApi,
        EventKind::Call { callee, api, .. } => match api {
            Some(ApiDetail::Http { .. }) => Category::Http,
            Some(ApiDetail::File { .. }) => Category::Files,
            Some(ApiDetail::Remote { .. }) => Category::Remotes,
            Some(ApiDetail::Hook { .. }) => Category::Hooks,
            Some(_) => Category::Executor,
            None => match callee {
                Callee::Method { class, method, .. } => {
                    if matches!(class.as_str(), "RemoteEvent" | "RemoteFunction" | "UnreliableRemoteEvent") {
                        Category::Remotes
                    } else if matches!(method.as_str(), "Connect" | "Once" | "ConnectParallel") {
                        Category::Tasks
                    } else {
                        Category::GameApi
                    }
                }
                Callee::Executor { name, .. } => match name.as_str() {
                    "loadstring" | "load" | "loadfile" | "dofile" | "require" => Category::Code,
                    _ => Category::Executor,
                },
                Callee::Builtin { name } if name.starts_with("task.") || name.starts_with("coroutine.") => Category::Tasks,
                Callee::Builtin { name } if name == "require" || name == "loadstring" => Category::Code,
                _ => Category::Other,
            },
        },
        EventKind::Spawn { .. } | EventKind::Connect { .. } | EventKind::Resume { .. } | EventKind::Yield { .. } | EventKind::ThreadEnd { .. } => Category::Tasks,
        EventKind::Load { .. } => Category::Code,
        EventKind::Error { .. } => Category::Errors,
        EventKind::HookRun { .. } => Category::Hooks,
        EventKind::Repeat { of, .. } => category(of),
    }
}

/// The URL's class (§7.5).
pub fn url_class(url: &str) -> Option<UrlClass> {
    let u = url.to_ascii_lowercase();
    let has = |p: &str| u.contains(p);
    if has("discord.com/api/webhooks") || has("discordapp.com/api/webhooks") || has("guilded.gg/webhooks")
        || has("api.telegram.org/bot") || has("hooks.slack.com") || has("webhook.site") || has("pipedream") || has("requestbin")
    {
        return Some(UrlClass::Webhook);
    }
    if has("ipify") || has("ip-api") || has("ipinfo") || has("grabify") || has("iplogger") {
        return Some(UrlClass::IpGrab);
    }
    if has("pastebin") || has("raw.githubusercontent") || has("gist.github") || has("luarmor") {
        return Some(UrlClass::CodeHost);
    }
    let host = u.split("://").nth(1).unwrap_or(&u).split('/').next().unwrap_or("");
    let roblox = host.ends_with("roblox.com");
    if roblox
        && (["auth.", "economy.", "trades.", "accountsettings.", "avatar.", "billing.", "premiumfeatures."].iter().any(|p| host.starts_with(p))
            || has("users.roblox.com/v1/users/authenticated"))
    {
        return Some(UrlClass::RobloxAuth);
    }
    if u.is_empty() {
        None
    } else {
        Some(UrlClass::Other)
    }
}

/// Flags an event raises by itself (rates and sequences are the builder's).
pub fn flags_for(ev: &Event) -> Vec<Flag> {
    let mut out = Vec::new();
    match &ev.kind {
        EventKind::Call { callee, api, .. } => {
            match api {
                Some(ApiDetail::Http { url_class, op, .. }) => {
                    out.push(if op == "connect" || op == "send" { Flag::Websocket } else { Flag::Http });
                    match url_class {
                        Some(UrlClass::Webhook) => out.push(Flag::Webhook),
                        Some(UrlClass::IpGrab) => out.push(Flag::IpGrab),
                        Some(UrlClass::RobloxAuth) => out.push(Flag::Cookie),
                        _ => {}
                    }
                }
                Some(ApiDetail::File { op, .. }) => match op.as_str() {
                    "write" | "append" | "makefolder" => out.push(Flag::FileWrite),
                    "delete" | "delfile" | "delfolder" => out.push(Flag::FileDelete),
                    _ => out.push(Flag::FileRead),
                },
                Some(ApiDetail::Remote { .. }) => out.push(Flag::Remote),
                Some(ApiDetail::Teleport { .. }) => out.push(Flag::Teleport),
                Some(ApiDetail::Clipboard { .. }) => out.push(Flag::Clipboard),
                Some(ApiDetail::Hook { .. }) => out.push(Flag::Hook),
                Some(ApiDetail::Input { .. }) => out.push(Flag::Input),
                Some(ApiDetail::Purchase { .. }) => out.push(Flag::Purchase),
                Some(ApiDetail::Setting { .. }) => out.push(Flag::Setting),
                None => {}
            }
            if let Callee::Executor { name, .. } = callee {
                match name.as_str() {
                    "queue_on_teleport" => out.push(Flag::Persistence),
                    "getrawmetatable" | "setrawmetatable" | "hookmetamethod" => out.push(Flag::Metatable),
                    "getgc" | "getreg" | "getregistry" | "filtergc" => out.push(Flag::ScansMemory),
                    "gethwid" => out.push(Flag::Fingerprint),
                    "getconnections" => out.push(Flag::DisablesGameCode),
                    _ => {}
                }
            }
            if let Callee::Method { method, .. } = callee {
                if method == "Kick" {
                    out.push(Flag::Kick);
                }
            }
        }
        EventKind::Load { origin, .. } => match origin {
            CodeOrigin::Http { .. } | CodeOrigin::Ws { .. } | CodeOrigin::Asset { .. } => out.push(Flag::RemoteCode),
            CodeOrigin::Decoded { .. } => out.push(Flag::Obfuscated),
            _ => {}
        },
        EventKind::EnvWrite { .. } => out.push(Flag::Env),
        EventKind::Error { .. } => out.push(Flag::Error),
        _ => {}
    }
    out
}

/// A short label for the summary and the `flag` push.
pub fn flag_label(flag: Flag) -> &'static str {
    match flag {
        Flag::Cookie => "touched your cookie",
        Flag::Secret => "touched a secret",
        Flag::Webhook => "webhook",
        Flag::Exfil => "sends your data out",
        Flag::RemoteCode => "runs remote code",
        Flag::Obfuscated => "obfuscated code",
        Flag::Purchase => "purchase",
        Flag::Persistence => "persistence",
        Flag::Teleport => "teleport",
        Flag::Kick => "kick",
        Flag::FileWrite => "file write",
        Flag::FileDelete => "file delete",
        Flag::Clipboard => "clipboard",
        Flag::Hook => "hook",
        Flag::Tamper => "tamper",
        Flag::Metatable => "metatable",
        Flag::DisablesGameCode => "disables game code",
        Flag::GuiInject => "GUI injection",
        Flag::RemoteSpam => "remote spam",
        Flag::Input => "input",
        Flag::Interaction => "interaction",
        Flag::Setting => "setting",
        Flag::PhysicsExploit => "physics exploit",
        Flag::CharacterMod => "character mod",
        Flag::HiddenProperty => "hidden property",
        Flag::Identity => "identity",
        Flag::Fingerprint => "fingerprint",
        Flag::ScansMemory => "scans memory",
        Flag::Account => "account",
        Flag::Social => "social",
        Flag::Chat => "chat",
        Flag::Voice => "voice",
        Flag::Http => "HTTP",
        Flag::HttpAttempt => "HTTP attempt",
        Flag::Remote => "remote",
        Flag::Websocket => "WebSocket",
        Flag::FileRead => "file read",
        Flag::Env => "env",
        Flag::IpGrab => "IP grabber",
        Flag::Error => "error",
    }
}

/// Byte entropy and the common obfuscator signatures (§7.4 `built`).
pub fn looks_obfuscated(src: &[u8]) -> bool {
    if src.len() <= 2048 {
        return false;
    }
    let mut counts = [0u64; 256];
    for b in src {
        counts[*b as usize] += 1;
    }
    let n = src.len() as f64;
    let entropy: f64 = counts.iter().filter(|c| **c > 0).map(|c| {
        let p = *c as f64 / n;
        -p * p.log2()
    }).sum();
    let head = String::from_utf8_lossy(&src[..src.len().min(4096)]);
    entropy > 5.5 || ["Luraph", "IronBrew", "MoonSec", "Prometheus"].iter().any(|s| head.contains(s))
}
