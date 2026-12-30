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
                    "loadstring" | "load" | "loadfile" | "dofile" | "require" | "queue_on_teleport" | "run_on_actor" => Category::Code,
                    "hookfunction" | "replaceclosure" | "hookmetamethod" | "hooksignal" | "restorefunction" | "restoresignal" => Category::Hooks,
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
        EventKind::Call { callee, self_, args, api, .. } => {
            match api {
                Some(ApiDetail::Http { url_class, op, method, body, .. }) => {
                    out.push(if op == "connect" || op == "send" { Flag::Websocket } else { Flag::Http });
                    match url_class {
                        Some(UrlClass::Webhook) => {
                            out.push(Flag::Webhook);
                            // Data posted to a webhook leaves for good.
                            if body.is_some() || method.eq_ignore_ascii_case("POST") {
                                out.push(Flag::Exfil);
                            }
                        }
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
            match callee {
                Callee::Executor { name, .. } | Callee::Builtin { name } => executor_flags(name, args, &mut out),
                Callee::Method { class, method, .. } => method_flags(class, method, self_.as_ref(), args, &mut out),
                _ => {}
            }
            // pcall(f, ...) / xpcall(f, h, ...): what f is.
            if let Callee::Builtin { name } = callee {
                if name == "pcall" || name == "xpcall" {
                    if let Some(Value::Func { name: Some(inner), .. }) = args.first() {
                        let rest: &[Value] = if name == "xpcall" { args.get(2..).unwrap_or(&[]) } else { args.get(1..).unwrap_or(&[]) };
                        executor_flags(inner, rest, &mut out);
                        if let Some(Value::Instance { class, .. }) = rest.first() {
                            method_flags(class, inner, rest.first(), rest.get(1..).unwrap_or(&[]), &mut out);
                        }
                    }
                }
            }
        }
        EventKind::NewIndex { target, key, value, .. } => newindex_flags(target, key, value, &mut out),
        EventKind::Index { target: Value::Instance { class, .. }, key, .. } if class == "Player" => {
            if matches!(key.as_str(), "UserId" | "AccountAge" | "MembershipType") {
                out.push(Flag::Identity);
            }
        }
        EventKind::Load { origin, .. } => match origin {
            CodeOrigin::Http { .. } | CodeOrigin::Ws { .. } | CodeOrigin::Asset { .. } => out.push(Flag::RemoteCode),
            CodeOrigin::Decoded { .. } => out.push(Flag::Obfuscated),
            _ => {}
        },
        EventKind::EnvWrite { .. } => out.push(Flag::Env),
        EventKind::Error { .. } => out.push(Flag::Error),
        EventKind::Repeat { of, .. } => {
            let inner = Event { kind: (**of).clone(), flags: Vec::new(), ..ev.clone() };
            out.extend(flags_for(&inner));
        }
        _ => {}
    }
    out.sort();
    out.dedup();
    out
}

fn str_arg(args: &[Value], i: usize) -> Option<&str> {
    match args.get(i) {
        Some(Value::Str { s, .. }) => Some(s.as_str()),
        _ => None,
    }
}

fn func_name(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::Func { name: Some(n), .. }) => Some(n.as_str()),
        _ => None,
    }
}

/// Executor functions by name (§16).
fn executor_flags(name: &str, args: &[Value], out: &mut Vec<Flag>) {
    let short = name.rsplit('.').next().unwrap_or(name);
    match short {
        "queue_on_teleport" | "queueonteleport" => out.push(Flag::Persistence),
        "getrawmetatable" | "setreadonly" | "make_writeable" | "makewriteable" | "make_readonly" | "makereadonly" | "isreadonly" => out.push(Flag::Metatable),
        "setrawmetatable" => {
            out.push(Flag::Metatable);
            if matches!(args.first(), Some(Value::Instance { .. })) {
                out.push(Flag::Tamper);
            }
        }
        "hookmetamethod" => {
            out.push(Flag::Hook);
            out.push(Flag::Metatable);
            if matches!(str_arg(args, 1), Some("__namecall" | "__index" | "__newindex")) {
                out.push(Flag::Tamper);
            }
        }
        "hookfunction" | "replaceclosure" | "detour_function" | "hookfunc" => {
            out.push(Flag::Hook);
            let target = func_name(args.first()).map(|n| n.rsplit(['.', ':']).next().unwrap_or(n));
            if matches!(target, Some("Kick" | "FireServer" | "InvokeServer" | "namecall" | "__namecall" | "__index" | "require" | "error"))
                || matches!(args.first(), Some(Value::Func { kind: FuncKind::Game { .. }, .. }))
            {
                out.push(Flag::Tamper);
            }
        }
        "hooksignal" | "restorefunction" | "restoresignal" => out.push(Flag::Hook),
        "getgc" | "filtergc" | "getreg" | "getregistry" | "getinstances" | "getnilinstances" | "getinstancelist" | "getscripts"
        | "getrunningscripts" | "getloadedmodules" | "getscriptclosure" | "getscriptfunction" | "getallthreads" | "getthreads"
        | "getsenv" | "getmenv" => out.push(Flag::ScansMemory),
        "gethwid" => {
            out.push(Flag::Identity);
            out.push(Flag::Fingerprint);
        }
        "setthreadidentity" | "setidentity" | "setthreadcontext" | "set_thread_identity" => out.push(Flag::Tamper),
        "setconstant" | "setupvalue" | "setupval" | "setstack" | "setproto" | "setupvalues" => out.push(Flag::Tamper),
        "firesignal" | "fireclickdetector" | "fireproximityprompt" | "firetouchinterest" | "firetouchtransmitter" => out.push(Flag::Interaction),
        "replicatesignal" => out.push(Flag::Remote),
        "keypress" | "keyrelease" | "keytap" | "mouse1click" | "mouse1press" | "mouse1release" | "mouse2click" | "mouse2press" | "mouse2release"
        | "mousemoveabs" | "mousemoverel" | "mousescroll" => out.push(Flag::Input),
        "gethiddenproperty" | "sethiddenproperty" | "gethiddenproperties" | "setscriptable" => {
            out.push(Flag::HiddenProperty);
            if short == "sethiddenproperty" && matches!(str_arg(args, 1), Some(p) if p.contains("Simulation") || p.contains("Physics") || p.contains("Network")) {
                out.push(Flag::PhysicsExploit);
            }
        }
        "setsimulationradius" | "set_simulation_radius" | "stepphysics" | "setphysicsenabled" => out.push(Flag::PhysicsExploit),
        "setfflag" => {
            out.push(Flag::Setting);
            out.push(Flag::Tamper);
        }
        "getfflag" => out.push(Flag::Setting),
        "setfpscap" | "setworkspacequota" => out.push(Flag::Setting),
        "gethui" | "get_hidden_gui" | "gethiddengui" | "protect_gui" | "protectgui" => out.push(Flag::GuiInject),
        "confirmpurchase" => out.push(Flag::Purchase),
        "delfile" | "delfolder" => out.push(Flag::FileDelete),
        "saveinstance" | "synsaveinstance" | "saveplace" => out.push(Flag::FileWrite),
        _ => {}
    }
}

/// Roblox methods with their own meaning (§16, "Roblox APIs").
fn method_flags(class: &str, method: &str, self_: Option<&Value>, args: &[Value], out: &mut Vec<Flag>) {
    let service = match self_ {
        Some(Value::Instance { class, .. }) => class.as_str(),
        _ => class,
    };
    match (service, method) {
        ("RemoteEvent" | "UnreliableRemoteEvent", "FireServer") | ("RemoteFunction", "InvokeServer") => {
            out.push(Flag::Remote);
            if matches!(self_, Some(Value::Instance { name, .. }) if name == "SayMessageRequest") {
                out.push(Flag::Chat);
            }
        }
        ("TeleportService", m) if m.starts_with("Teleport") => out.push(Flag::Teleport),
        ("Player", "Kick") => out.push(Flag::Kick),
        ("MarketplaceService", m) if m.starts_with("Prompt") => out.push(Flag::Purchase),
        ("TextChannel", "SendAsync") | ("TextChatService", "SendAsync") | ("Chat", "Chat") => out.push(Flag::Chat),
        ("Players", "ReportAbuse") | ("Player", "RequestFriendship") | ("Player", "RevokeFriendship") => out.push(Flag::Social),
        ("SocialService", _) => out.push(Flag::Social),
        ("StarterGui", "SetCore") => {
            if matches!(str_arg(args, 0), Some(n) if n.contains("Friend") || n.contains("Block")) {
                out.push(Flag::Social);
            }
        }
        ("VirtualInputManager" | "VirtualUser", _) => out.push(Flag::Input),
        ("HttpService", "GetAsync" | "PostAsync" | "RequestAsync" | "GetSecret") => out.push(Flag::HttpAttempt),
        ("InsertService", "LoadAsset" | "LoadAssetVersion") | ("DataModel", "GetObjects") => out.push(Flag::RemoteCode),
        // A game script (not one the run made) destroyed.
        ("LocalScript" | "Script" | "ModuleScript", "Destroy") => {
            if matches!(self_, Some(Value::Instance { created_by_run: false, .. })) {
                out.push(Flag::DisablesGameCode)
            }
        }
        _ => {}
    }
}

fn is_character_part(v: &Value) -> bool {
    match v {
        Value::Instance { name, .. } => matches!(name.as_str(), "HumanoidRootPart" | "Torso" | "UpperTorso" | "LowerTorso" | "Head"),
        _ => false,
    }
}

/// Property writes (§16): character mods, GUI injection, disabling scripts.
fn newindex_flags(target: &Value, key: &str, value: &Value, out: &mut Vec<Flag>) {
    let Value::Instance { class, .. } = target else { return };
    match (class.as_str(), key) {
        ("Humanoid", "WalkSpeed" | "JumpPower" | "JumpHeight" | "HipHeight" | "Health" | "MaxHealth" | "UseJumpPower" | "PlatformStand" | "Sit") => {
            out.push(Flag::CharacterMod)
        }
        ("Workspace", "Gravity") => out.push(Flag::CharacterMod),
        (_, "CFrame" | "Velocity" | "AssemblyLinearVelocity" | "Position") if is_character_part(target) => out.push(Flag::CharacterMod),
        (_, "CanCollide") if is_character_part(target) => out.push(Flag::CharacterMod),
        (_, "Parent") => {
            if let Value::Instance { class: parent, path, .. } = value {
                if parent == "CoreGui" || path.iter().any(|seg| seg.class == "CoreGui") {
                    out.push(Flag::GuiInject);
                }
            }
        }
        ("LocalScript" | "Script" | "ModuleScript", "Disabled" | "Enabled") => {
            if matches!(target, Value::Instance { created_by_run: false, .. }) {
                out.push(Flag::DisablesGameCode)
            }
        }
        _ => {}
    }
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
        Flag::NetworkCap => "network cap hit",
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
