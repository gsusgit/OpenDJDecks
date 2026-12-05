//! The daemon's answers, as far as this client reads them. Unknown fields
//! are ignored, so a newer soulseek-rs keeps working with an older client.

use serde::{Deserialize, Serialize};

/// What `auth` answers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthResult {
    pub daemon_version: String,
    pub protocol: u32,
    pub username: String,
}

/// What `daemon.status` answers: who the daemon is and what its session
/// does. Field names follow the daemon's OpenRPC schema.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonStatus {
    /// The Soulseek account the daemon is logged in as.
    pub username: String,
    pub daemon_version: String,
    pub protocol: u32,
    /// Where finished transfers land, on the daemon's host.
    pub download_dir: String,
    /// The port peers reach this machine on, if the listener is on.
    pub listen_port: Option<u16>,
    /// The Soulseek server in use.
    pub server: Option<String>,
    pub uptime_secs: u64,
    /// Control connections attached to the daemon (this one included).
    pub clients: u32,
    /// `"displaced"` (another login with the same account; terminal) or
    /// `"disconnected"` (the daemon reconnects by itself).
    pub session_loss: Option<String>,
    pub shared_folders: u32,
    pub shared_files: u64,
}

impl DaemonStatus {
    /// Another client logged in with the same account: the server drops this
    /// session and it does not come back.
    pub fn displaced(&self) -> bool {
        self.session_loss.as_deref() == Some("displaced")
    }

    /// The server connection dropped; the daemon reconnects on its own.
    pub fn disconnected(&self) -> bool {
        self.session_loss.as_deref() == Some("disconnected")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_fields_are_ignored() {
        let s: DaemonStatus = serde_json::from_str(
            r#"{"username":"gsus","daemon_version":"19.1.0","download_dir":"/d",
                "listen_port":null,"uptime_secs":3,"clients":1,
                "shared_folders":0,"shared_files":0,"future_field":[1,2]}"#,
        )
        .unwrap();
        assert_eq!(s.username, "gsus");
        assert_eq!(s.download_dir, "/d");
        assert_eq!(s.listen_port, None);
        assert!(!s.displaced() && !s.disconnected());
    }

    #[test]
    fn session_loss_is_read() {
        let s = DaemonStatus {
            session_loss: Some("displaced".into()),
            ..Default::default()
        };
        assert!(s.displaced() && !s.disconnected());
        let s = DaemonStatus {
            session_loss: Some("disconnected".into()),
            ..Default::default()
        };
        assert!(!s.displaced() && s.disconnected());
        let s = DaemonStatus {
            session_loss: Some("something new".into()),
            ..Default::default()
        };
        assert!(!s.displaced() && !s.disconnected());
    }
}
