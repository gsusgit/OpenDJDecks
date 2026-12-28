//! Soulseek through the local `soulseek-rs` daemon.
//!
//! A Soulseek account can be connected once. The daemon (`soulseek-rs
//! daemon`) holds that session and shares it with every local client over a
//! Unix socket: newline-delimited JSON-RPC 2.0 with `auth` first (openrpc
//! 1.3.2, schema version 2). OpenDJDecks never logs in itself, so it can
//! search and download while the same account stays connected in the
//! terminal.
//!
//! One short connection per call: the daemon keeps searches and transfers
//! across clients, so a daemon restart costs nothing.

mod model;
mod presence;
#[cfg(unix)]
mod rpc;

/// Windows: the daemon listens on a Unix socket, so every call says it is
/// not available here (the rest of the app still builds).
#[cfg(not(unix))]
mod rpc {
    use serde_json::Value;
    use std::path::Path;

    #[derive(Debug, thiserror::Error)]
    pub enum Error {
        #[error("the soulseek-rs daemon is only available on Linux and macOS")]
        Unsupported,
    }

    pub(crate) struct Connection;

    impl Connection {
        pub(crate) fn open(_path: &Path) -> Result<Self, Error> {
            Err(Error::Unsupported)
        }

        pub(crate) fn call(&mut self, _method: &str, _params: Value) -> Result<Value, Error> {
            Err(Error::Unsupported)
        }
    }
}

pub use model::{
    AuthResult, DaemonStatus, Download, DownloadMetadata, DownloadStarted, DownloadStatus,
    Downloads, PeerResults, RemoteFile, SearchResults,
};
pub use rpc::Error;

use serde_json::json;
use std::path::{Path, PathBuf};

/// A client for one daemon socket.
#[derive(Clone, Debug)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// The client a stored setting asks for: empty or blank means
    /// [`default_socket`].
    pub fn from_setting(socket: &str) -> Self {
        let s = socket.trim();
        Self::new(if s.is_empty() {
            default_socket()
        } else {
            PathBuf::from(s)
        })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Authenticates and reads the daemon's state. Fails when the daemon is
    /// not running.
    pub fn status(&self) -> Result<DaemonStatus, Error> {
        let mut c = self.connect()?;
        let answer = c.call("daemon.status", json!({}))?;
        serde_json::from_value(answer).map_err(|e| Error::Parse(e.to_string()))
    }

    /// Puts a search on the wire; the daemon returns at once and results
    /// accumulate as peers answer.
    pub fn start_search(&self, query: &str) -> Result<(), Error> {
        let mut c = self.connect()?;
        c.call("search.start", json!({ "query": query }))?;
        Ok(())
    }

    /// Everything that has answered `query` so far (since the daemon
    /// started, shared with its other clients).
    pub fn search_results(&self, query: &str) -> Result<SearchResults, Error> {
        let mut c = self.connect()?;
        let answer = c.call("search.results", json!({ "query": query }))?;
        serde_json::from_value(answer).map_err(|e| Error::Parse(e.to_string()))
    }

    /// Queues a download; its progress is read with [`Client::downloads`].
    pub fn start_download(
        &self,
        username: &str,
        filename: &str,
        size: u64,
        metadata: DownloadMetadata,
    ) -> Result<Download, Error> {
        let mut c = self.connect()?;
        let answer = c.call(
            "download.start",
            json!({
                "username": username,
                "filename": filename,
                "size": size,
                "metadata": metadata,
            }),
        )?;
        let started: DownloadStarted =
            serde_json::from_value(answer).map_err(|e| Error::Parse(e.to_string()))?;
        Ok(started.download)
    }

    /// Every transfer the daemon knows about (its other clients' too).
    pub fn downloads(&self) -> Result<Vec<Download>, Error> {
        let mut c = self.connect()?;
        let answer = c.call("download.list", json!({}))?;
        let list: Downloads =
            serde_json::from_value(answer).map_err(|e| Error::Parse(e.to_string()))?;
        Ok(list.downloads)
    }

    /// Stops a transfer; the daemon deletes its partial file.
    pub fn cancel_download(&self, username: &str, filename: &str) -> Result<(), Error> {
        let mut c = self.connect()?;
        c.call(
            "download.cancel",
            json!({ "username": username, "filename": filename }),
        )?;
        Ok(())
    }

    /// Lands future transfers in `directory` on the daemon's host (its own
    /// clients' downloads too, until it changes again).
    pub fn set_download_dir(&self, directory: &str) -> Result<(), Error> {
        let mut c = self.connect()?;
        c.call("download.set_dir", json!({ "directory": directory }))?;
        Ok(())
    }

    fn connect(&self) -> Result<rpc::Connection, Error> {
        let mut c = rpc::Connection::open(&self.socket)?;
        // The socket's permissions already prove the caller is this user.
        let answer = c.call("auth", json!({}))?;
        serde_json::from_value::<AuthResult>(answer).map_err(|e| Error::Parse(e.to_string()))?;
        Ok(c)
    }
}

/// The daemon socket found without configuration: the first candidate that
/// exists, else the first one (so the error names a plausible path).
pub fn default_socket() -> PathBuf {
    let env = std::env::var_os("SOULSEEK_DAEMON").map(PathBuf::from);
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    pick_socket(env.as_deref(), data.as_deref(), runtime.as_deref())
}

/// The candidates in order (pure): an explicit path (the setting or
/// `SOULSEEK_DAEMON`, when it names a socket rather than a `host:port` of a
/// remote daemon), then the daemon's own locations.
pub(crate) fn pick_socket(
    env: Option<&Path>,
    data: Option<&Path>,
    runtime: Option<&Path>,
) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = env.filter(|p| is_socket_path(p)) {
        candidates.push(p.to_path_buf());
    }
    if let Some(d) = data {
        // This soulseek-rs keeps its socket under `state/`; older layouts
        // put it one level up.
        candidates.push(d.join("soulseek-rs").join("state").join("daemon.sock"));
        candidates.push(d.join("soulseek-rs").join("daemon.sock"));
    }
    if let Some(r) = runtime {
        candidates.push(r.join("soulseek-rs").join("daemon.sock"));
    }
    candidates
        .iter()
        .find(|p| p.exists())
        .or(candidates.first())
        .cloned()
        .unwrap_or_else(|| PathBuf::from("soulseek-rs").join("daemon.sock"))
}

/// A path, not `host:port` (the token-authenticated TCP address of a remote
/// daemon is not used here).
fn is_socket_path(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sock"))
        || p.components().count() > 1
}


pub use presence::{leave as leave_daemon, register as register_client};

/// Whether soulseek-rs has an account saved on this machine: a username in
/// its config.toml and that account's password in the keychain (or a
/// password_cmd). Only then is the daemon started on its own; without an
/// account it would run logged out. The password itself is never kept nor
/// logged: only whether one is stored.
#[must_use]
pub fn saved_account() -> bool {
    let Some(text) = config_file().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return false;
    };
    let Some(user) = config_string(&text, "username").filter(|u| !u.is_empty()) else {
        return false;
    };
    if config_string(&text, "password_cmd").is_some_and(|c| !c.is_empty()) {
        return true;
    }
    // The keychain entry soulseek-rs writes: service "soulseek-rs", account =
    // the username. secret-tool exits non-zero when there is none.
    std::process::Command::new("secret-tool")
        .args(["lookup", "service", "soulseek-rs", "username", &user])
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.iter().all(u8::is_ascii_whitespace))
}

/// A top-level string key of soulseek-rs's config.toml, trimmed. Only the
/// plain form soulseek-rs writes is read: key = "value", before any table.
fn config_string(text: &str, key: &str) -> Option<String> {
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            return None;
        }
        let Some(rest) = line.strip_prefix(key) else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))?;
        return Some(value.trim().to_string());
    }
    None
}

/// soulseek-rs's config file, where it keeps it.
fn config_file() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SOULSEEK_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("config.toml"));
    }
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(dir.join("soulseek-rs").join("config.toml"))
}

impl Client {
    /// Ask the daemon to stop, as soulseek-rs daemon stop does.
    pub fn stop(&self) -> Result<(), Error> {
        let mut c = self.connect()?;
        c.call("daemon.stop", json!({}))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_existing_candidate_wins() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("share");
        // Nothing exists yet: the first default location (the one this
        // soulseek-rs uses), so the error names the real path.
        let none = pick_socket(None, Some(&data), None);
        assert_eq!(none, data.join("soulseek-rs/state/daemon.sock"));
        // A daemon that keeps its socket one level up still wins once it
        // exists.
        std::fs::create_dir_all(data.join("soulseek-rs")).unwrap();
        std::fs::write(data.join("soulseek-rs/daemon.sock"), b"").unwrap();
        assert_eq!(
            pick_socket(None, Some(&data), None),
            data.join("soulseek-rs/daemon.sock")
        );
    }

    #[test]
    fn an_explicit_socket_path_comes_first() {
        let own = PathBuf::from("/run/user/1000/soulseek-rs/daemon.sock");
        assert_eq!(pick_socket(Some(&own), None, None), own);
        // `host:port` is a remote daemon, not a socket we use.
        let tcp = PathBuf::from("192.0.2.10:50300");
        assert_ne!(pick_socket(Some(&tcp), None, None), tcp);
        // A bare name without a slash is not a path either.
        assert_ne!(
            pick_socket(Some(Path::new("daemon")), None, None),
            PathBuf::from("daemon")
        );
    }

    #[test]
    fn a_blank_setting_uses_the_default_socket() {
        let c = Client::from_setting("   ");
        assert_eq!(c.socket(), default_socket().as_path());
        let c = Client::from_setting(" /tmp/x.sock ");
        assert_eq!(c.socket(), Path::new("/tmp/x.sock"));
    }
}
