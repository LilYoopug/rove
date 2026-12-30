//! Every Roblox client build this copy of Rove can present, each as one
//! complete identity: the version string (User-Agent, login packet
//! UserAgentStr, `version()`, RunService:GetRobloxVersion), the macOS upload,
//! the client git hash (RunService.ClientGitHash) and the login values
//! (packets 138, 144 and 146). One identity is chosen and every field comes
//! from it, so Rove never claims one build while sending another's keys.
//!
//! Which one: the build whose version equals Roblox's live MacPlayer version
//! (clientsettings `client-version/MacPlayer`). When the live version is not
//! in the table, or clientsettings can't be read, the NEWEST identity here is
//! presented whole, and the session report and notice say "Roblox build X is
//! not baked into this Rove". Roblox rolled the Mac client forward to
//! 0.753.0.7530000 and back to 0.751.0.7511608 within 25 minutes on 29 Dec
//! 2026; with both baked in, Rove follows such a roll in either direction.
//!
//! Adding a build is one entry at the end of `BUILDS`:
//! 1. Extract its values from the Mac arm64 client with the build-keys tool
//!    (`~/luraph-agents/build-keys/extract.py <bk_dir> <RobloxPlayer>` prints
//!    a JSON; `entry.py <that json> <version> <upload> <git hash>` prints the
//!    entry below, ready to paste). The git hash is the 40-hex build string
//!    in the binary.
//! 2. Save the extraction JSON as
//!    `tests/fixtures/login/builds/<version>.json`; the tests check the entry
//!    against it (identifier, packet-144 words, packet-146 constant, checksum
//!    samples).
//! 3. Move `supported-roblox.json` (and its baked copies) when Rove ships for
//!    the build.
//!
//! This file needs only `std`: the terminal, the desktop app and rove-web
//! include it (through `roblox_user_agent.rs`) to pick the same version.

// The desktop app and the terminal read only the versions, not the keys.
#![allow(dead_code)]

use std::sync::OnceLock;

/// What the login packets carry that is fixed inside one Roblox client build:
/// the build's key (stored ROT13-encoded in the client), the stored words `A`,
/// `B`, `C0`, `C4` and `C8`, and three outputs of the client's bit-mixing
/// function. They change with most Roblox releases, and game servers stop
/// accepting older builds' values some time after a release (the session is
/// closed with code 280, "your version of Roblox may be out of date").
///
/// Read from the macOS arm64 client with IDA and bounded Unicorn execution of
/// the client's own mixer and ticket checksum (build-keys `extract.py`).
#[derive(Debug, PartialEq, Eq)]
pub struct LoginKeys {
    pub key_rot13: &'static str,
    /// The stored word `A`: first in packet 144 and in the build identifier.
    pub a: u32,
    /// The stored word `B`: last in packet 144.
    pub b: u32,
    /// The stored word `C0`, the ticket checksum's seed.
    pub c0: u32,
    /// The stored word `C4`, the ticket checksum's constant.
    pub c4: u32,
    /// The stored word `C8`.
    pub c8: u32,
    /// mix(C0 * K)
    pub mix_seed: u32,
    /// mix(C0 * C4 * K)
    pub mix_both: u32,
    /// mix(C0 * C4 * K2)
    pub mix_both_second: u32,
    /// The multiplier `K`; the ticket checksum's flags are C0 * (C4 + K).
    /// Only its low 16 bits matter there.
    pub multiplier: u32,
    /// The mask the identifier applies to each byte of `A`.
    pub a_byte_mask: u32,
}

/// One Roblox client build, whole.
#[derive(Debug, PartialEq, Eq)]
pub struct RobloxBuild {
    /// `MAJOR.MINOR.PATCH.BUILD`, as clientsettings and the client name it.
    pub version: &'static str,
    /// The macOS upload (`clientVersionUpload` of the MacPlayer feed).
    pub upload: &'static str,
    /// The client's git hash (RunService.ClientGitHash).
    pub git_hash: &'static str,
    pub login: LoginKeys,
}

/// The 0.751 builds' login values (read from 0.751.0.7511587; 7511605 and
/// 7511608 extract to exactly these).
const KEYS_0751: LoginKeys = LoginKeys {
    key_rot13: "3939qs8r036pn653qsrr0r4n840s1q4o3rnq56rp",
    a: 0xb50e_8b48,
    b: 0x4eb7_9434,
    c0: 0x752f_ab0b,
    c4: 0x557b_b5d7,
    c8: 0x6bf1_6e33,
    mix_seed: 0xbe62_05ec,
    mix_both: 0x0e09_9a8f,
    mix_both_second: 0xdda6_e22e,
    multiplier: 0x0000_05df,
    a_byte_mask: 0x0000_00ff,
};

/// Oldest first; the last is the newest, presented when Roblox's live build
/// is not here.
pub const BUILDS: &[RobloxBuild] = &[
    // Read on a real client: tests/fixtures/real-client/engine-surface-0751.txt.
    RobloxBuild {
        version: "0.751.0.7511587",
        upload: "version-946bb971ab374656",
        git_hash: "b255d6d43711c7d38147611b1b20f03862d82c28",
        login: KEYS_0751,
    },
    // The 0.751.0.7511605 binary's own build string.
    RobloxBuild {
        version: "0.751.0.7511605",
        upload: "version-9949074535e54a0f",
        git_hash: "73ab4c4ef732352377aab7e22e3a9a1dd46310ce",
        login: KEYS_0751,
    },
    // The 0.751.0.7511608 build string, the same in the Mac and Windows binaries.
    RobloxBuild {
        version: "0.751.0.7511608",
        upload: "version-fa2c38e97b164862",
        git_hash: "8103ba16c15ba5b51910099a97e143be9f6db7b2",
        login: KEYS_0751,
    },
    // macOS 0.753.0.7530000 (29 Dec 2026, live on the Mac feed 22:39-23:03
    // UTC, then rolled back). New key, A/B/C8, mixes and multiplier; C0 and
    // C4 unchanged. Packet 144 has 5 closing words (A & 0xc != 0).
    RobloxBuild {
        version: "0.753.0.7530000",
        upload: "version-59e78f132afa431f",
        git_hash: "92cf9da274731f0a492255df34c93308eac6fc81",
        login: LoginKeys {
            key_rot13: "2os4s67128n9n7pro93n6no43902q98s2nso425q",
            a: 0xce8d_88ed,
            b: 0x3b68_0a03,
            c0: 0x752f_ab0b,
            c4: 0x557b_b5d7,
            c8: 0x3c95_b58e,
            mix_seed: 0xdd9d_3ecd,
            mix_both: 0xabee_89b8,
            mix_both_second: 0xfeb1_27e2,
            multiplier: 0xec57_05e3,
            a_byte_mask: 0x0000_00ff,
        },
    },
];

/// The newest build Rove has baked in.
pub const NEWEST: &RobloxBuild = &BUILDS[BUILDS.len() - 1];

/// The baked identity for exactly `version`, if there is one.
pub fn baked(version: &str) -> Option<&'static RobloxBuild> {
    BUILDS.iter().find(|build| build.version == version)
}

/// The identity to present for Roblox's live version `live` (`None`: not
/// known): that build when it is baked, else the newest one.
pub fn for_live(live: Option<&str>) -> &'static RobloxBuild {
    live.and_then(baked).unwrap_or(NEWEST)
}

/// Testing only: `ROVE_TEST_FORCE_ROBLOX_BUILD=<baked version>` presents that
/// identity whatever the live version is (to check a build's keys against
/// game servers before Roblox moves to it). Unset in production; a version
/// that isn't baked is ignored. Read once per process.
pub const FORCE_ENV: &str = "ROVE_TEST_FORCE_ROBLOX_BUILD";

pub fn forced() -> Option<&'static RobloxBuild> {
    static FORCED: OnceLock<Option<&'static RobloxBuild>> = OnceLock::new();
    *FORCED.get_or_init(|| {
        let wanted = std::env::var(FORCE_ENV).ok()?;
        let build = baked(wanted.trim());
        match build {
            Some(build) => eprintln!(
                "warning: {FORCE_ENV} is set: presenting Roblox {} whatever Roblox's live version is (testing only)",
                build.version
            ),
            None => eprintln!("warning: {FORCE_ENV}={wanted:?} is not a baked Roblox build; ignored"),
        }
        build
    })
}

/// The identity this process presents for live version `live`: the forced
/// one when testing, else `for_live`.
pub fn presented(live: Option<&str>) -> &'static RobloxBuild {
    forced().unwrap_or_else(|| for_live(live))
}

/// The warning for a live version that has no baked identity, `None` when it
/// has one (or isn't known).
pub fn not_baked_warning(live: Option<&str>) -> Option<String> {
    let live = live?;
    if baked(live).is_some() {
        return None;
    }
    Some(format!(
        "Roblox build {live} is not baked into this Rove; it presents Roblox {} (its version, login keys and git hash), so games may be able to detect it until Rove is updated.",
        NEWEST.version
    ))
}

/// Every baked version, oldest first.
pub fn baked_versions() -> impl Iterator<Item = &'static str> {
    BUILDS.iter().map(|build| build.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(version: &str) -> Vec<u64> {
        version.split('.').map(|part| part.parse().unwrap()).collect()
    }

    #[test]
    fn builds_are_unique_well_formed_and_oldest_first() {
        for pair in BUILDS.windows(2) {
            assert!(parts(pair[0].version) < parts(pair[1].version), "{} then {}", pair[0].version, pair[1].version);
        }
        for build in BUILDS {
            assert_eq!(build.version.split('.').count(), 4);
            assert!(build.upload.starts_with("version-") && build.upload.len() == 24, "{}", build.upload);
            assert!(build.git_hash.len() == 40 && build.git_hash.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(build.login.key_rot13.len(), 40);
            assert_eq!(BUILDS.iter().filter(|other| other.upload == build.upload).count(), 1);
            assert_eq!(BUILDS.iter().filter(|other| other.git_hash == build.git_hash).count(), 1);
        }
        assert_eq!(NEWEST.version, "0.753.0.7530000");
    }

    #[test]
    fn the_live_build_is_presented_when_baked_else_the_newest() {
        assert_eq!(for_live(Some("0.751.0.7511608")).version, "0.751.0.7511608");
        assert_eq!(for_live(Some("0.753.0.7530000")).version, "0.753.0.7530000");
        assert_eq!(for_live(Some("0.751.0.7511605")).version, "0.751.0.7511605");
        for unknown in [Some("0.754.0.7540001"), Some("0.750.0.7502041"), Some(""), None] {
            assert_eq!(for_live(unknown), NEWEST, "{unknown:?}");
        }
        assert_eq!(not_baked_warning(Some("0.751.0.7511608")), None);
        assert_eq!(not_baked_warning(None), None);
        assert_eq!(
            not_baked_warning(Some("0.754.0.7540001")).as_deref(),
            Some("Roblox build 0.754.0.7540001 is not baked into this Rove; it presents Roblox 0.753.0.7530000 (its version, login keys and git hash), so games may be able to detect it until Rove is updated.")
        );
    }
}
