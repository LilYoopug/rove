//! The Roblox build this copy of Rove supports, and the warning shown when
//! Roblox's live version has moved on from it.
//!
//! `supported-roblox.json` at the repository root is the single source of
//! truth. It is included here at compile time, and the desktop app (and
//! play.rove.wtf, built from the same frontend) imports it at build time.
//! Rove is checked against that build: the login keys (`login.rs`), the client
//! git hash (`rust_host/compat_members.rs`), the engine API, behaviour checked
//! on the real client and the vendored player scripts. When Roblox ships
//! another build, games may be able to tell Rove apart from it until Rove is
//! checked against the new one and updated.
//!
//! This is not `client_version::FALLBACK_VERSION`. That constant only stands
//! in for the live version in the User-Agent while clientsettings can't be
//! reached, and it follows the live deployment so gamejoin keeps accepting the
//! agent. The supported version moves only when Rove's internals do.

use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::client_version::valid_version;

/// The repository's `supported-roblox.json`, as built.
const SOURCE: &str = include_str!("../../supported-roblox.json");

struct Supported {
    version: String,
    set: String,
}

fn parse(text: &str) -> Option<Supported> {
    let value: Value = serde_json::from_str(text).ok()?;
    let version = value.get("version")?.as_str()?;
    let set = value.get("set").and_then(Value::as_str).unwrap_or_default();
    valid_version(version).then(|| Supported {
        version: version.to_owned(),
        set: set.to_owned(),
    })
}

fn built_in() -> Option<&'static Supported> {
    static PARSED: OnceLock<Option<Supported>> = OnceLock::new();
    PARSED.get_or_init(|| parse(SOURCE)).as_ref()
}

/// The supported Roblox version, such as `0.751.0.7511605`. `None` only if the
/// built-in file were malformed, which the tests rule out.
pub fn supported_version() -> Option<&'static str> {
    built_in().map(|supported| supported.version.as_str())
}

/// The day (`YYYY-MM-DD`) Rove moved to the supported version.
pub fn supported_since() -> Option<&'static str> {
    built_in()
        .map(|supported| supported.set.as_str())
        .filter(|set| !set.is_empty())
}

/// The warning for a live Roblox version that isn't the supported one, worded
/// as the app and rove.wtf word it. `None` when they match, or when either
/// isn't a version at all (nothing is known, so nothing is claimed).
pub fn warning_for(supported: &str, live: &str) -> Option<String> {
    if live == supported || !valid_version(live) || !valid_version(supported) {
        return None;
    }
    let moved = if newer(live, supported) {
        "updated to"
    } else {
        "is now on"
    };
    Some(format!(
        "Roblox {moved} {live}. This version of Rove supports {supported}, so games may be able to detect it until Rove is updated."
    ))
}

/// `warning_for` against the live version this process fetched for its
/// User-Agent. Never touches the network, and never compares the fallback
/// version, which Roblox didn't confirm.
pub fn warning() -> Option<String> {
    let live = crate::client_version::fetched_version()?;
    warning_for(supported_version()?, &live)
}

/// A session report's `client_version`: the version and User-Agent the session
/// used, the supported version and, when Roblox confirmed a different live
/// version (`fetched`), the warning.
pub fn client_version_report(version: &str, user_agent: &str, fetched: Option<&str>) -> Value {
    let supported = supported_version();
    let mut report = json!({
        "version": version,
        "user_agent": user_agent,
        "supported_version": supported,
    });
    if let Some(warning) = fetched
        .zip(supported)
        .and_then(|(live, supported)| warning_for(supported, live))
    {
        report["version_warning"] = json!(warning);
    }
    report
}

/// Numeric, part by part (`0.752.0.1` is newer than `0.751.0.7511605`).
fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| {
        v.split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parts(a) > parts(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repository_file_names_the_build_rove_comes_from() {
        let supported = parse(SOURCE).expect("supported-roblox.json parses");
        assert!(valid_version(&supported.version));
        assert_eq!(supported_version(), Some(supported.version.as_str()));
        // Checked against 0.751.0.7511605: login keys, git hash, API, player scripts.
        assert_eq!(supported_version(), Some("0.751.0.7511605"));
        let set = supported_since().expect("the file says when it was set");
        assert!(
            set.len() == 10
                && set.as_bytes()[4] == b'-'
                && set.as_bytes()[7] == b'-'
                && set.bytes().filter(u8::is_ascii_digit).count() == 8,
            "set is a YYYY-MM-DD date: {set}"
        );
    }

    #[test]
    fn a_malformed_file_supports_nothing() {
        assert!(parse("").is_none());
        assert!(parse("{}").is_none());
        assert!(parse(r#"{"version":"0.751"}"#).is_none());
        assert!(parse(r#"{"version":7511587}"#).is_none());
        let bare = parse(r#"{"version":"0.751.0.7511587"}"#).unwrap();
        assert_eq!(bare.set, "");
    }

    #[test]
    fn warns_only_when_the_live_version_differs() {
        assert_eq!(warning_for("0.751.0.7511587", "0.751.0.7511587"), None);
        assert_eq!(
            warning_for("0.751.0.7511587", "0.751.0.7511605").as_deref(),
            Some("Roblox updated to 0.751.0.7511605. This version of Rove supports 0.751.0.7511587, so games may be able to detect it until Rove is updated.")
        );
        // Numeric order, not text order: 0.752 is newer than 0.751 whatever its build.
        assert!(warning_for("0.751.0.7511587", "0.752.0.100")
            .unwrap()
            .starts_with("Roblox updated to 0.752.0.100."));
        // A rollback still differs from the build Rove comes from.
        assert_eq!(
            warning_for("0.751.0.7511587", "0.750.0.7501200").as_deref(),
            Some("Roblox is now on 0.750.0.7501200. This version of Rove supports 0.751.0.7511587, so games may be able to detect it until Rove is updated.")
        );
    }

    #[test]
    fn an_unknown_live_version_is_no_alarm() {
        for live in ["", "unknown", "0.751", "0.751.0.7511605\n", "0.751.x.1"] {
            assert_eq!(warning_for("0.751.0.7511587", live), None, "{live:?}");
        }
    }

    #[test]
    fn session_reports_carry_the_supported_version_and_the_warning() {
        let supported = supported_version().unwrap();
        let ua = crate::client_version::app_user_agent(supported);
        let same = client_version_report(supported, &ua, Some(supported));
        assert_eq!(same["version"], supported);
        assert_eq!(same["user_agent"], ua.as_str());
        assert_eq!(same["supported_version"], supported);
        assert!(same.get("version_warning").is_none());

        let moved_ua = crate::client_version::app_user_agent("0.999.0.9990001");
        let moved = client_version_report("0.999.0.9990001", &moved_ua, Some("0.999.0.9990001"));
        assert_eq!(moved["user_agent"], "Roblox/DarwinRobloxApp/0.999.0.9990001 (GlobalDist; RobloxDirectDownload)");
        assert_eq!(moved["version"], "0.999.0.9990001");
        assert_eq!(moved["supported_version"], supported);
        assert_eq!(
            moved["version_warning"].as_str(),
            warning_for(supported, "0.999.0.9990001").as_deref()
        );

        // The User-Agent's fallback isn't a version Roblox confirmed: no warning.
        let unconfirmed = client_version_report("0.999.0.9990001", &moved_ua, None);
        assert_eq!(unconfirmed["supported_version"], supported);
        assert!(unconfirmed.get("version_warning").is_none());
    }
}
