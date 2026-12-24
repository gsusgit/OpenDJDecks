//! Private credentials for the tag cleaner (Discogs token and optional
//! custom OpenAI-compatible API key).
//!
//! Stored in `<data_dir>/tag_cleaner/credentials.json` with mode `0600` on
//! Unix — never inside `library.sqlite`.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// Secrets kept apart from `Settings` and `library.sqlite`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Credentials {
    /// Optional personal access token for the Discogs API.
    pub discogs_token: String,
    /// Optional API key for the `custom` OpenAI-compatible provider.
    pub custom_api_key: String,
}

impl Credentials {
    pub fn has_discogs_token(&self) -> bool {
        !self.discogs_token.trim().is_empty()
    }

    pub fn has_custom_api_key(&self) -> bool {
        !self.custom_api_key.trim().is_empty()
    }
}

/// Location of the private credentials file.
pub(crate) fn path() -> PathBuf {
    od_library::data_dir()
        .join("tag_cleaner")
        .join("credentials.json")
}

/// Loads saved credentials, returning empty defaults if missing or unreadable.
pub(crate) fn load() -> Credentials {
    let p = path();
    let Ok(raw) = fs::read_to_string(&p) else {
        return Credentials::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Saves credentials atomically with `0600` permissions on Unix.
pub(crate) fn save(creds: &Credentials) -> Result<(), String> {
    let p = path();
    let dir = p
        .parent()
        .ok_or_else(|| "invalid credentials path".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("create credentials dir: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }

    let body = serde_json::to_string_pretty(creds)
        .map_err(|e| format!("serialize credentials: {e}"))?;

    let tmp = dir.join("credentials.json.tmp");
    write_private_file(&tmp, body.as_bytes())?;
    fs::rename(&tmp, &p).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("commit credentials file: {e}")
    })
}

fn write_private_file(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("open credentials file: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("write credentials file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("sync credentials file: {e}"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod credentials file: {e}"))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|e| format!("open credentials file: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("write credentials file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("sync credentials file: {e}"))?;
        Ok(())
    }
}
