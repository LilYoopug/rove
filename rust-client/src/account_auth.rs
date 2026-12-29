//! Ordinary account-session loading and identity confirmation.
//!
//! Constructing an account session only reads and validates a local private
//! cookie. `validate` sends one normal authenticated-user GET and accepts only
//! a non-challenged JSON identity response. It does not answer game-server
//! authentication messages or synthesize account state.

use crate::allocation::{HttpReply, RobloxSession, SessionError};
use serde_json::Value;
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

const COOKIE_LIMIT: usize = 32 * 1024;
const IDENTITY_TEXT_LIMIT: usize = 256;

/// What a credential file must be, said the same way wherever one is asked
/// for.
#[cfg(not(windows))]
const CREDENTIAL_FILE_RULES: &str = "The file holds one .ROBLOSECURITY cookie and nothing else, \
    and must be readable only by you: chmod 600 on the file, chmod 700 on its folder";
#[cfg(windows)]
const CREDENTIAL_FILE_RULES: &str = "The file holds one .ROBLOSECURITY cookie and nothing else, \
    and must be in a folder only your Windows account can open";

/// The message is fixed text, or fixed text around the place a credential file
/// is looked for. It never holds anything read from a file or from Roblox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountError(Cow<'static, str>, bool);

impl AccountError {
    const fn new(message: &'static str) -> Self {
        Self(Cow::Borrowed(message), false)
    }

    pub fn retryable_lookup(&self) -> bool {
        self.1
    }

    /// This error, about the credential file Rove read because none was
    /// named: it says which file that was and how to name another, where the
    /// error about a named file asks to check the path given.
    fn in_default_file(self, file: &Path) -> Self {
        let reason = self.0.strip_suffix(CHECK_NAMED_FILE).unwrap_or(&self.0);
        let message = format!(
            "No account credential was named, so Rove used {}. {}. To use another file, pass --credential-file FILE.",
            file.display(),
            reason.trim_end_matches('.')
        );
        Self(Cow::Owned(message), self.1)
    }
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AccountError {}

impl From<SessionError> for AccountError {
    fn from(_: SessionError) -> Self {
        // Session errors may acquire upstream detail in the future. Keep this
        // boundary safe for CLI/UI reporting even if a transport regresses.
        Self::new("Could not create an account session")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AuthenticatedIdentity {
    user_id: u64,
    name: String,
    display_name: String,
}

impl AuthenticatedIdentity {
    pub fn user_id(&self) -> u64 {
        self.user_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}

impl fmt::Debug for AuthenticatedIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticatedIdentity")
            .field("user_id", &"[VERIFIED]")
            .field("name", &"[REDACTED]")
            .field("display_name", &"[REDACTED]")
            .finish()
    }
}

/// The last session cookie this process loaded, only for the env logger's
/// secret matcher (it redacts the value wherever a logged script puts it).
static REDACTION_COOKIE: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);

/// The account's session cookie, for building the env logger's redaction
/// matcher only (never logged, never sent). None without an account.
pub fn session_cookie_for_redaction() -> Option<Vec<u8>> {
    REDACTION_COOKIE.lock().ok().and_then(|c| c.clone())
}

/// A locally loaded account session. Its identity is absent until Roblox
/// confirms it with the authenticated-user endpoint.
pub struct AccountSession {
    session: RobloxSession,
    identity: Option<AuthenticatedIdentity>,
}

impl fmt::Debug for AccountSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountSession")
            .field("session", &"[REDACTED]")
            .field("identity", &self.identity)
            .finish()
    }
}

impl AccountSession {
    /// Load an explicit account credential file without performing any
    /// network request.
    pub fn from_private_file(path: impl AsRef<Path>) -> Result<Self, AccountError> {
        let cookie = read_private_cookie(path.as_ref())?;
        Self::from_cookie(&cookie)
    }

    /// Load `secrets/roblox-cookie.txt` beneath the supplied project root.
    pub fn from_project_root(root: impl AsRef<Path>) -> Result<Self, AccountError> {
        Self::from_private_file(root.as_ref().join("secrets/roblox-cookie.txt"))
    }

    /// Load the credential a user keeps for Rove, when no file was named:
    /// `secrets/roblox-cookie.txt` under `RCR_SESSION_ROOT` if that is set,
    /// otherwise the user's own file ([`user_credential_file`]), otherwise the
    /// one in the source tree this program was built from (a developer's).
    /// When there is none, the error says where the user's file goes and how
    /// to name another.
    pub fn from_default_project() -> Result<Self, AccountError> {
        Self::from_default_files(|name| std::env::var_os(name))
    }

    /// [`Self::from_default_project`], with `env` reading the environment.
    fn from_default_files(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, AccountError> {
        if let Some(root) = env("RCR_SESSION_ROOT") {
            return Self::from_project_root(root);
        }
        let own = user_credential_file(&env);
        let built_from = built_from_credential_file();
        let exists = |file: &Path| fs::symlink_metadata(file).is_ok();
        match default_credential_file(own.as_deref(), &built_from, exists) {
            // The user named no file: what went wrong with this one names it.
            Ok(file) => Self::from_private_file(file).map_err(|error| error.in_default_file(file)),
            Err(message) => Err(AccountError(Cow::Owned(message), false)),
        }
    }

    /// Construct from a value obtained directly from the user or a secret
    /// store. The string is not retained by this module after RobloxSession
    /// has taken its redacted secret copy; no network request is performed.
    pub fn from_cookie(cookie: &str) -> Result<Self, AccountError> {
        if let Ok(mut held) = REDACTION_COOKIE.lock() {
            *held = Some(cookie.as_bytes().to_vec());
        }
        Ok(Self {
            session: RobloxSession::new(cookie)?,
            identity: None,
        })
    }

    /// Confirm the account through Roblox's ordinary authenticated-user API.
    /// A login challenge, non-200 response, malformed body, or absent identity
    /// is reported as an error with no response content or credential details.
    pub fn validate(&mut self) -> Result<&AuthenticatedIdentity, AccountError> {
        if self.identity.is_none() {
            let reply = self
                .session
                .request(
                    "users.roblox.com",
                    "/v1/users/authenticated",
                    "GET",
                    None,
                    false,
                )
                .map_err(|e| AccountError(
                    Cow::Borrowed(e.network_message().unwrap_or("Could not verify the account session")),
                    e.retryable_lookup(),
                ))?;
            self.identity = Some(parse_authenticated_identity(&reply)?);
        }
        Ok(self
            .identity
            .as_ref()
            .expect("identity was set by validation"))
    }

    /// The id is available only after successful response validation.
    pub fn user_id(&self) -> Option<u64> {
        self.identity.as_ref().map(AuthenticatedIdentity::user_id)
    }

    pub fn identity(&self) -> Option<&AuthenticatedIdentity> {
        self.identity.as_ref()
    }

    pub fn session(&mut self) -> &mut RobloxSession {
        &mut self.session
    }

    pub fn into_parts(self) -> (RobloxSession, AuthenticatedIdentity) {
        let identity = self
            .identity
            .expect("account must be validated before joining");
        (self.session, identity)
    }
}

/// Where a user keeps the credential for Rove when no file is named. `env`
/// reads an environment variable.
///
/// - Windows: `%LOCALAPPDATA%\rove\secrets\roblox-cookie.txt`
/// - elsewhere: `$XDG_CONFIG_HOME/rove/secrets/roblox-cookie.txt`, which is
///   `~/.config/rove/secrets/roblox-cookie.txt` unless that variable names
///   another folder
///
/// `None` when the variables that place it are not set.
fn user_credential_file(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| env(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let folder = if cfg!(windows) {
        set("LOCALAPPDATA")?
    } else {
        // The XDG rule: a value that is not a full path is ignored.
        match set("XDG_CONFIG_HOME").filter(|folder| folder.is_absolute()) {
            Some(folder) => folder,
            None => set("HOME")?.join(".config"),
        }
    };
    Some(folder.join("rove").join("secrets").join("roblox-cookie.txt"))
}

/// The credential file of the source tree this program was built from. It is
/// there on a developer's machine and on no one else's.
fn built_from_credential_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or(Path::new(env!("CARGO_MANIFEST_DIR")))
        .join("secrets/roblox-cookie.txt")
}

/// Which credential file to read when none was named: the user's `own` if it
/// `exists`, then the source tree's (`built_from`). When neither is there, the
/// message to show: it names the user's own place, never the source tree, and
/// says how to name a file instead.
fn default_credential_file<'a>(
    own: Option<&'a Path>,
    built_from: &'a Path,
    exists: impl Fn(&Path) -> bool,
) -> Result<&'a Path, String> {
    if let Some(file) = own.into_iter().chain([built_from]).find(|file| exists(file)) {
        return Ok(file);
    }
    Err(match own {
        Some(own) => format!(
            "No account credential was named, and there is none at {}. Pass --credential-file FILE, \
             or save the file there. {CREDENTIAL_FILE_RULES}.",
            own.display()
        ),
        None => format!("No account credential was named. Pass --credential-file FILE. {CREDENTIAL_FILE_RULES}."),
    })
}

fn parse_authenticated_identity(reply: &HttpReply) -> Result<AuthenticatedIdentity, AccountError> {
    if reply.challenge_present {
        return Err(AccountError::new("Roblox requires an account challenge"));
    }
    if reply.http_status != 200 {
        if matches!(reply.http_status, 408 | 500..=599) {
            return Err(AccountError(Cow::Borrowed("Roblox account lookup temporarily unavailable"), true));
        }
        return Err(AccountError::new(
            "Roblox did not authenticate this account session",
        ));
    }
    if !reply
        .content_type
        .split(';')
        .next()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(AccountError::new(
            "Roblox returned an unexpected account response",
        ));
    }
    let body = reply
        .data
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(|| AccountError::new("Roblox returned an unexpected account response"))?;
    let user_id = body
        .get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| AccountError::new("Roblox returned an unexpected account identity"))?;
    let name = bounded_identity_text(body.get("name"))
        .ok_or_else(|| AccountError::new("Roblox returned an unexpected account identity"))?;
    let display_name = body
        .get("displayName")
        .and_then(|value| bounded_identity_text(Some(value)))
        .unwrap_or_else(|| name.clone());
    Ok(AuthenticatedIdentity {
        user_id,
        name,
        display_name,
    })
}

fn bounded_identity_text(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    if text.trim().is_empty()
        || text.len() > IDENTITY_TEXT_LIMIT
        || text.chars().any(char::is_control)
    {
        return None;
    }
    Some(text.to_owned())
}

// A named file that is not there. The path is not repeated: these messages
// are also shown where the file is one an app made, in a place of its own.
// For a file no one named, `AccountError::in_default_file` takes off how they
// end and names the file instead.
const CHECK_NAMED_FILE: &str = ". Check the path given with --credential-file";
#[cfg(unix)]
const NO_CREDENTIAL_FILE: &str =
    "The account credential file does not exist or cannot be opened. Check the path given with --credential-file";
#[cfg(unix)]
const NO_CREDENTIAL_FOLDER: &str =
    "The folder of the account credential file does not exist or cannot be opened. Check the path given with --credential-file";

fn read_private_cookie(path: &Path) -> Result<String, AccountError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        // Reject a symlinked secrets directory before opening the final file.
        let parent = path.parent().ok_or_else(|| AccountError::new(NO_CREDENTIAL_FILE))?;
        let parent_meta =
            fs::symlink_metadata(parent).map_err(|_| AccountError::new(NO_CREDENTIAL_FOLDER))?;
        let euid = unsafe { libc::geteuid() };
        if !parent_meta.file_type().is_dir()
            || parent_meta.uid() != euid
            || parent_meta.mode() & 0o077 != 0
        {
            return Err(AccountError::new(
                "The folder of the account credential file must be yours and closed to everyone else: chmod 700",
            ));
        }

        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let mut file = options
            .open(path)
            .map_err(|_| AccountError::new(NO_CREDENTIAL_FILE))?;
        validate_private_file(&file)?;
        read_cookie_bytes(&mut file)
    }
    #[cfg(windows)]
    {
        let mut file = rove_client_core::windows_private::open_read(path, COOKIE_LIMIT as u64)
            .map_err(|_| AccountError::new("Credential file and directory must be private, regular Windows files under 32 KiB. In the Rove app: update to the latest Rove, or quit Rove, delete the handoff folder in %APPDATA%\\wtf.rove.desktop and open Rove again. With --credential-file: keep the file in a folder only your Windows account can open"))?;
        read_cookie_bytes(&mut file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(AccountError::new(
            "Secure account credential loading is unsupported on this platform",
        ))
    }
}

#[cfg(unix)]
fn validate_private_file(file: &File) -> Result<(), AccountError> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|_| AccountError::new(NO_CREDENTIAL_FILE))?;
    let euid = unsafe { libc::geteuid() };
    if !meta.is_file()
        || meta.uid() != euid
        || meta.mode() & 0o077 != 0
        || meta.len() > COOKIE_LIMIT as u64
    {
        return Err(AccountError::new(
            "The account credential file must be a regular file of yours, closed to everyone else (chmod 600) and under 32 KiB",
        ));
    }
    Ok(())
}

fn read_cookie_bytes(file: &mut File) -> Result<String, AccountError> {
    let mut bytes = Vec::with_capacity(COOKIE_LIMIT.min(4096));
    file.take((COOKIE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| AccountError::new("Account credential file could not be read"))?;
    if bytes.len() > COOKIE_LIMIT {
        return Err(AccountError::new("Account credential exceeds 32 KiB"));
    }
    let value = std::str::from_utf8(&bytes)
        .map_err(|_| AccountError::new("Account credential must be UTF-8"))?
        .trim();
    if value.is_empty() {
        return Err(AccountError::new("Account credential file is empty"));
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn reply(status: u16, challenge: bool, content_type: &str, data: Option<Value>) -> HttpReply {
        HttpReply {
            http_status: status,
            challenge_present: challenge,
            challenge: None,
            content_type: content_type.to_owned(),
            data,
        }
    }

    #[test]
    fn accepts_only_a_nonchallenged_positive_account_identity() {
        let accepted = parse_authenticated_identity(&reply(
            200,
            false,
            "application/json; charset=utf-8",
            Some(json!({"id":123,"name":"AltName","displayName":"Alt Display"})),
        ))
        .unwrap();
        assert_eq!(accepted.user_id(), 123);
        assert_eq!(accepted.name(), "AltName");
        assert_eq!(accepted.display_name(), "Alt Display");

        let fallback = parse_authenticated_identity(&reply(
            200,
            false,
            "application/json",
            Some(json!({"id":123,"name":"AltName"})),
        ))
        .unwrap();
        assert_eq!(fallback.display_name(), "AltName");
    }

    #[test]
    fn account_checks_retry_temporary_errors_only() {
        for (status, challenge, retry) in [(401,false,false), (403,false,false),
            (429,false,false), (503,false,true), (503,true,false), (408,false,true)] {
            let error = parse_authenticated_identity(&reply(status, challenge, "application/json", None)).unwrap_err();
            assert_eq!(error.retryable_lookup(), retry);
        }
    }

    #[test]
    fn rejects_http_errors_challenges_and_malformed_identity() {
        let cases = [
            reply(
                403,
                false,
                "application/json",
                Some(json!({"id":123,"name":"Alt"})),
            ),
            reply(
                200,
                true,
                "application/json",
                Some(json!({"id":123,"name":"Alt"})),
            ),
            reply(
                200,
                false,
                "text/html",
                Some(json!({"id":123,"name":"Alt"})),
            ),
            reply(
                200,
                false,
                "application/json",
                Some(json!({"id":0,"name":"Alt"})),
            ),
            reply(
                200,
                false,
                "application/json",
                Some(json!({"id":true,"name":"Alt"})),
            ),
            reply(
                200,
                false,
                "application/json",
                Some(json!({"id":123,"name":"\n"})),
            ),
            reply(200, false, "application/json", None),
        ];
        for item in cases {
            assert!(parse_authenticated_identity(&item).is_err());
        }
    }

    #[test]
    fn cookie_and_account_debug_never_expose_credentials_or_names() {
        let marker = "synthetic-cookie-secret-not-real";
        let account = AccountSession::from_cookie(marker).unwrap();
        assert_eq!(account.user_id(), None);
        assert!(!format!("{account:?}").contains(marker));
        assert!(!format!("{:?}", account.session).contains(marker));

        let identity = parse_authenticated_identity(&reply(
            200,
            false,
            "application/json",
            Some(json!({"id":123,"name":"SyntheticPrivateName"})),
        ))
        .unwrap();
        assert!(!format!("{identity:?}").contains("SyntheticPrivateName"));
    }

    #[cfg(unix)]
    #[test]
    fn reads_only_owner_private_regular_cookie_file_and_redacts_failures() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let directory = std::env::temp_dir().join(format!(
            "rcr-account-auth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.join("roblox-cookie.txt");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true).mode(0o600);
        let mut file = options.open(&path).unwrap();
        file.write_all(b"synthetic-cookie\n").unwrap();
        drop(file);
        assert_eq!(read_private_cookie(&path).unwrap(), "synthetic-cookie");

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_private_cookie(&path).is_err());
        let leaked_symlink = directory.join("link-cookie.txt");
        std::os::unix::fs::symlink(&path, &leaked_symlink).unwrap();
        assert!(read_private_cookie(&leaked_symlink).is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_default_credential_file_is_the_users_own_not_the_build_machines() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| pairs.iter().find(|pair| pair.0 == name).map(|pair| OsString::from(pair.1))
        };
        #[cfg(not(windows))]
        {
            let file = |pairs| user_credential_file(env(pairs));
            assert_eq!(
                file(&[("HOME", "/home/someone")]),
                Some(PathBuf::from("/home/someone/.config/rove/secrets/roblox-cookie.txt"))
            );
            // XDG_CONFIG_HOME moves it; a value that is empty or not a full
            // path is ignored, as the XDG rule says.
            assert_eq!(
                file(&[("HOME", "/home/someone"), ("XDG_CONFIG_HOME", "/srv/config")]),
                Some(PathBuf::from("/srv/config/rove/secrets/roblox-cookie.txt"))
            );
            assert_eq!(
                file(&[("HOME", "/home/someone"), ("XDG_CONFIG_HOME", "")]),
                Some(PathBuf::from("/home/someone/.config/rove/secrets/roblox-cookie.txt"))
            );
            assert_eq!(
                file(&[("HOME", "/home/someone"), ("XDG_CONFIG_HOME", "relative/config")]),
                Some(PathBuf::from("/home/someone/.config/rove/secrets/roblox-cookie.txt"))
            );
            assert_eq!(file(&[]), None);
            assert_eq!(file(&[("HOME", "")]), None);
        }
        #[cfg(windows)]
        {
            assert_eq!(
                user_credential_file(env(&[("LOCALAPPDATA", r"C:\Users\someone\AppData\Local")])),
                Some(PathBuf::from(r"C:\Users\someone\AppData\Local\rove\secrets\roblox-cookie.txt"))
            );
            assert_eq!(user_credential_file(env(&[])), None);
        }
        // The source tree this program was built from is still read when a
        // developer keeps a credential there, but it is never the place a
        // user is sent to.
        assert!(built_from_credential_file().ends_with("secrets/roblox-cookie.txt"));
        assert!(built_from_credential_file().starts_with(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()));
    }

    #[test]
    fn with_no_credential_anywhere_the_message_says_where_one_goes_and_how_to_name_one() {
        let own = Path::new("/home/someone/.config/rove/secrets/roblox-cookie.txt");
        let built_from = Path::new("/build/machine/rove/secrets/roblox-cookie.txt");
        // The user's own file first, then a developer's.
        assert_eq!(default_credential_file(Some(own), built_from, |_| true), Ok(own));
        assert_eq!(default_credential_file(Some(own), built_from, |file| file == built_from), Ok(built_from));
        assert_eq!(default_credential_file(None, built_from, |_| true), Ok(built_from));

        let message = default_credential_file(Some(own), built_from, |_| false).unwrap_err();
        assert!(
            message.starts_with(
                "No account credential was named, and there is none at \
                 /home/someone/.config/rove/secrets/roblox-cookie.txt. Pass --credential-file FILE, \
                 or save the file there. The file holds one .ROBLOSECURITY cookie and nothing else, "
            ),
            "{message}"
        );
        #[cfg(not(windows))]
        assert!(
            message.ends_with("must be readable only by you: chmod 600 on the file, chmod 700 on its folder."),
            "{message}"
        );
        // Nobody is sent to the machine this program was built on.
        assert!(!message.contains("/build/machine"), "{message}");

        let nowhere = default_credential_file(None, built_from, |_| false).unwrap_err();
        assert!(
            nowhere.starts_with("No account credential was named. Pass --credential-file FILE. The file holds one .ROBLOSECURITY cookie"),
            "{nowhere}"
        );
        assert!(!nowhere.contains("/build/machine"), "{nowhere}");
    }

    #[cfg(unix)]
    #[test]
    fn a_default_credential_file_is_read_with_the_same_privacy_checks_as_a_named_one() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let home = std::env::temp_dir().join(format!(
            "rove-default-credential-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let own = user_credential_file(|name| (name == "HOME").then(|| home.clone().into_os_string())).unwrap();
        let folder = own.parent().unwrap();
        let nothing = Path::new("/nonexistent/rove/secrets/roblox-cookie.txt");
        let exists = |file: &Path| fs::symlink_metadata(file).is_ok();

        // Nothing saved yet: the message names the user's own place.
        let message = default_credential_file(Some(own.as_path()), nothing, exists).unwrap_err();
        assert!(message.contains(&own.display().to_string()) && message.contains("--credential-file FILE"), "{message}");

        fs::create_dir_all(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        let mut options = OpenOptions::new();
        options.create_new(true).write(true).mode(0o600);
        options.open(&own).unwrap().write_all(b"synthetic-default-cookie\n").unwrap();
        assert_eq!(default_credential_file(Some(own.as_path()), nothing, exists), Ok(own.as_path()));
        assert!(AccountSession::from_private_file(&own).is_ok());

        // Open to others, the file or its folder: refused, with the fix.
        fs::set_permissions(&own, fs::Permissions::from_mode(0o644)).unwrap();
        let error = AccountSession::from_private_file(&own).unwrap_err().to_string();
        assert_eq!(error, "The account credential file must be a regular file of yours, closed to everyone else (chmod 600) and under 32 KiB");
        fs::set_permissions(&own, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        let error = AccountSession::from_private_file(&own).unwrap_err().to_string();
        assert_eq!(error, "The folder of the account credential file must be yours and closed to everyone else: chmod 700");
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();

        // A named file that is not there, and one whose folder is not there.
        let error = AccountSession::from_private_file(folder.join("missing.txt")).unwrap_err().to_string();
        assert_eq!(error, "The account credential file does not exist or cannot be opened. Check the path given with --credential-file");
        let error = AccountSession::from_private_file(folder.join("missing/cookie.txt")).unwrap_err().to_string();
        assert_eq!(error, "The folder of the account credential file does not exist or cannot be opened. Check the path given with --credential-file");
        // None of them repeats what a credential file holds.
        assert!(!format!("{message}{error}").contains("synthetic-default-cookie"));
        fs::remove_dir_all(home).unwrap();
    }

    // With no --credential-file, a default file that is there but cannot be
    // used is named in the error, which says how to name another, and never
    // asks to check a path that was not given.
    #[cfg(unix)]
    #[test]
    fn a_default_credential_file_that_cannot_be_used_is_named_in_its_error() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let home = std::env::temp_dir().join(format!(
            "rove-default-credential-error-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let env = |name: &str| (name == "HOME").then(|| home.clone().into_os_string());
        let own = user_credential_file(env).unwrap();
        let folder = own.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        let mut options = OpenOptions::new();
        options.create_new(true).write(true).mode(0o600);
        options.open(&own).unwrap().write_all(b"synthetic-default-cookie\n").unwrap();
        let said = |reason: &str| {
            format!(
                "No account credential was named, so Rove used {}. {reason}. To use another file, pass --credential-file FILE.",
                own.display()
            )
        };
        let error = || AccountSession::from_default_files(env).unwrap_err().to_string();

        // Its folder as `mkdir -p` makes it, open to others.
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(error(), said("The folder of the account credential file must be yours and closed to everyone else: chmod 700"));
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        // The file open to others.
        fs::set_permissions(&own, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(error(), said("The account credential file must be a regular file of yours, closed to everyone else (chmod 600) and under 32 KiB"));
        fs::set_permissions(&own, fs::Permissions::from_mode(0o600)).unwrap();
        // Private: it is read.
        assert!(AccountSession::from_default_files(env).is_ok());

        // A link in its place is not followed.
        let real = folder.join("real-cookie.txt");
        fs::rename(&own, &real).unwrap();
        std::os::unix::fs::symlink(&real, &own).unwrap();
        let linked = error();
        assert_eq!(linked, said("The account credential file does not exist or cannot be opened"));
        assert!(!linked.contains("Check the path given") && !linked.contains("synthetic-default-cookie"), "{linked}");
        // A named file keeps its own words.
        assert_eq!(
            AccountSession::from_private_file(&own).unwrap_err().to_string(),
            "The account credential file does not exist or cannot be opened. Check the path given with --credential-file"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_loads_private_credentials_and_private_links_without_network() {
        let directory = std::env::temp_dir().join(format!(
            "rove-credential-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        drop(rove_client_core::windows_private::create_directory(&directory).unwrap());
        let cookie = directory.join("synthetic-cookie.txt");
        let mut file = rove_client_core::windows_private::create_file(&cookie, false).unwrap();
        file.write_all(b"synthetic-cookie\r\n").unwrap();
        drop(file);
        assert_eq!(read_private_cookie(&cookie).unwrap(), "synthetic-cookie");
        let link = directory.join("synthetic-link.json");
        let url = "https://www.roblox.com/share?code=0123456789abcdef0123456789abcdef&type=Server";
        let mut file = rove_client_core::windows_private::create_file(&link, false).unwrap();
        serde_json::to_writer(&mut file, &serde_json::json!({"url":url})).unwrap();
        drop(file);
        assert_eq!(
            crate::join_coordinator::read_private_share_link(&link).unwrap(),
            url
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&cookie)
            .unwrap();
        file.write_all(&vec![b'x'; COOKIE_LIMIT]).unwrap();
        drop(file);
        let error = read_private_cookie(&cookie).unwrap_err().to_string();
        assert!(!error.contains("synthetic-cookie"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
