//! Assets and payloads embedded at build time (see build.rs): the web build
//! of the desktop UI, and optionally the session worker plus its data bundle
//! for single-binary installs.

pub mod gen {
    include!(concat!(env!("OUT_DIR"), "/embedded_gen.rs"));
}

use gen::{DATA_FILES, UI_ASSETS, WORKER};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

/// Cache root for the extracted worker: ROVE_WEB_CACHE, else the platform's
/// user cache dir, else the temp dir.
fn cache_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("ROVE_WEB_CACHE") {
        return PathBuf::from(dir);
    }
    #[cfg(unix)]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
            return PathBuf::from(xdg).join("rove-web");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".cache").join("rove-web");
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("rove-web");
        }
    }
    std::env::temp_dir().join("rove-web")
}

/// Short content hash of everything embedded for the worker: the binary
/// plus every data file's path and bytes. Changes whenever either does.
fn payload_tag(worker: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(worker);
    for (path, bytes) in DATA_FILES {
        hash.update(path.as_bytes());
        hash.update(bytes);
    }
    let digest = hash.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn worker_file_name() -> &'static str {
    if cfg!(windows) {
        "rove-session-worker.exe"
    } else {
        "rove-session-worker"
    }
}

/// Path of the embedded session worker, extracting it (and its data bundle)
/// on first use. `None` when this build has no worker embedded.
///
/// The extraction directory is keyed by a hash of the embedded payloads, so
/// upgrading rove-web extracts the new worker and data instead of reusing a
/// stale copy.
pub fn worker_path() -> Option<PathBuf> {
    let bytes = WORKER?;
    let dir = cache_root().join(format!("runtime-{}", payload_tag(bytes)));
    let exe = dir.join(worker_file_name());
    if exe.is_file() {
        return Some(exe);
    }

    // Extract to a sibling temp dir, then rename into place so a second
    // rove-web starting at the same time never sees a half-written worker.
    let tmp = cache_root().join(format!("runtime.tmp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).ok()?;
    let result = (|| -> std::io::Result<()> {
        let exe_tmp = tmp.join(worker_file_name());
        fs::write(&exe_tmp, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe_tmp, fs::Permissions::from_mode(0o755))?;
        }
        // The worker finds its data bundle in `data/` beside itself.
        let data_dir = tmp.join("data");
        for (rel, bytes) in DATA_FILES {
            let mut path = data_dir.clone();
            for part in rel.split('/') {
                path.push(part);
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, bytes)?;
        }
        fs::write(tmp.join(".complete"), b"ok")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&tmp);
        return None;
    }
    if fs::rename(&tmp, &dir).is_err() {
        // Another process won the race; its complete copy is fine.
        let _ = fs::remove_dir_all(&tmp);
    }
    if exe.is_file() {
        Some(exe)
    } else {
        None
    }
}

/// Exact embedded asset for an absolute URL path, or `None`.
pub fn asset(path: &str) -> Option<&'static gen::UiAsset> {
    UI_ASSETS.iter().find(|a| a.path == path)
}

/// The SPA shell, embedded when the UI was built in.
pub fn index_html() -> Option<&'static gen::UiAsset> {
    asset("/index.html")
}
