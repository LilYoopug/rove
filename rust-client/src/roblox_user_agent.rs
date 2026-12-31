//! The User-Agent the real Roblox client sends, and where Rove reads the
//! version it carries. One file for every Rove program, so they claim the same
//! client and version: headless_luau and the terminal include it through
//! `client_version`, the desktop app and rove-web through `#[path]` from
//! `roblox.rs`. It needs only std and serde_json, so any of them can.
//!
//! From the 0.751.0.7511605 macOS client (RobloxPlayer, read in IDA): at launch
//! it builds one string, the platform prefix "Roblox/Darwin" and
//! "RobloxApp/<its build version> (GlobalDist; RobloxDirectDownload)" joined
//! with the format "{}{}" (sub_103CB9B34), so there is no space between the
//! two. Its HTTP request constructor (sub_10221E87C) sends that string as the
//! User-Agent of every request, gamejoin included, and the login packet's
//! UserAgentStr is a copy of it.

use std::time::Duration;

// Every baked client build, whole (version, git hash, login keys). A sibling
// file, by path, so it resolves the same wherever this file is included.
#[path = "roblox_builds.rs"]
pub mod roblox_builds;

/// The macOS client's platform prefix (entry 1 of its platform table).
pub const PLATFORM_PREFIX: &str = "Roblox/Darwin";

/// Roblox's live macOS client version, which the User-Agent carries.
pub const VERSION_URL: &str = "https://clientsettings.roblox.com/v2/client-version/MacPlayer";

/// Used until a live fetch succeeds, and when a fetch fails with no version
/// read before it (see `version_after_read`): the newest build baked into this
/// Rove (`roblox_builds::NEWEST`), so the version, the login keys and the git
/// hash presented without a live read all come from one build.
///
/// This is only the User-Agent's stand-in, not the version Rove supports. The
/// supported version (`supported_version`, from the repository's
/// supported-roblox.json) is the build Rove ships for.
pub const FALLBACK_VERSION: &str = roblox_builds::NEWEST.version;

/// The version to present while Roblox's live (MacPlayer) version is `live`:
/// that version when its build is baked in, else the newest baked one. What
/// the User-Agent carries, so it always names the build whose keys and git
/// hash Rove sends (`roblox_builds::presented`).
// The session worker reads the whole build (`roblox_builds::presented`); the
// desktop app and rove-web only need its version.
#[allow(dead_code)]
pub fn presented_version(live: Option<&str>) -> &'static str {
    roblox_builds::presented(live).version
}

/// How long a fetched version stays good before another attempt.
pub const VERSION_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// A failed fetch is retried sooner than a good one expires.
pub const VERSION_RETRY: Duration = Duration::from_secs(60);
/// How long one fetch of the version may take.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(6);

/// Plausible `MAJOR.MINOR.PATCH.BUILD` version string, bounded.
pub fn valid_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text.split('.').count() == 4
        && text.split('.').all(|part| {
            !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit())
        })
}

/// The version in clientsettings' answer (`{"version": "0.751.0.7511605", ...}`).
pub fn version_from_reply(body: &serde_json::Value) -> Option<String> {
    let version = body.get("version")?.as_str()?;
    valid_version(version).then(|| version.to_owned())
}

/// The version to keep after one read of clientsettings: what it answered;
/// when the read failed, the version kept `before` it (Roblox's live one, read
/// at most `VERSION_TTL` ago), so a failed refresh doesn't drop this program
/// back to `FALLBACK_VERSION` while the others keep the live one; and the
/// fallback only when there was none. A failed read is tried again after
/// `VERSION_RETRY`.
pub fn version_after_read(read: Option<&str>, before: Option<&str>) -> String {
    read.or(before).unwrap_or(FALLBACK_VERSION).to_owned()
}

/// The real client's User-Agent for `version`, such as
/// `Roblox/DarwinRobloxApp/0.751.0.7511605 (GlobalDist; RobloxDirectDownload)`.
pub fn app_user_agent(version: &str) -> String {
    format!("{PLATFORM_PREFIX}RobloxApp/{version} (GlobalDist; RobloxDirectDownload)")
}

/// Every program that includes this file runs these.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_keeps_the_version_read_before_it() {
        assert_eq!(version_after_read(Some("0.752.0.7520001"), Some("0.751.0.7511605")), "0.752.0.7520001");
        assert_eq!(version_after_read(None, Some("0.752.0.7520001")), "0.752.0.7520001");
        assert_eq!(version_after_read(Some("0.752.0.7520001"), None), "0.752.0.7520001");
        assert_eq!(version_after_read(None, None), FALLBACK_VERSION);
    }

    #[test]
    fn the_presented_version_is_always_a_baked_build() {
        assert_eq!(FALLBACK_VERSION, roblox_builds::NEWEST.version);
        assert_eq!(presented_version(Some("0.751.0.7511608")), "0.751.0.7511608");
        assert_eq!(presented_version(Some("0.753.0.7530000")), "0.753.0.7530000");
        assert_eq!(presented_version(Some("0.754.0.7540001")), FALLBACK_VERSION);
        assert_eq!(presented_version(None), FALLBACK_VERSION);
    }
}
