//! The daemon's answers, as far as this client reads them. Unknown fields
//! are ignored, so a newer soulseek-rs keeps working with an older client.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

/// What `search.results` answers: every peer that has answered so far.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SearchResults {
    pub results: Vec<PeerResults>,
}
/// One peer's answer to a search.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PeerResults {
    pub username: String,
    /// Free upload slots (0 = the peer makes you queue).
    pub slots: u8,
    /// Advertised speed, bytes per second.
    pub speed: u32,
    pub files: Vec<RemoteFile>,
}

/// One file a peer offers.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct RemoteFile {
    /// The path on the peer, with its own separators
    /// (`Artist\\Album\\Track.flac`).
    pub name: String,
    pub size: u64,
    /// Soulseek attribute codes: 0 = bitrate in kbps (0 = variable),
    /// 1 = length in seconds.
    pub attribs: BTreeMap<String, u64>,
}

impl RemoteFile {
    /// The name without its folders.
    pub fn basename(&self) -> &str {
        self.name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(self.name.as_str())
    }

    /// The advertised bitrate; 0 (variable) and a missing one read as none.
    pub fn bitrate_kbps(&self) -> Option<u32> {
        self.attribs
            .get("0")
            .and_then(|v| u32::try_from(*v).ok())
            .filter(|b| *b > 0)
    }

    /// The length the peer advertises.
    pub fn length_seconds(&self) -> Option<u32> {
        self.attribs.get("1").and_then(|v| u32::try_from(*v).ok())
    }
}

/// What `download.start` answers: the transfer it queued.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DownloadStarted {
    pub download: Download,
}

/// What `download.list` answers.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Downloads {
    pub downloads: Vec<Download>,
}

/// One transfer the daemon knows about.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Download {
    pub username: String,
    /// The file's path on the peer.
    pub filename: String,
    pub size: u64,
    pub status: DownloadStatus,
    /// The position in the peer's queue, when it makes you queue.
    pub queue_position: Option<u32>,
    /// Where the file lands, on the daemon's host.
    pub download_directory: String,
    pub token: Option<u32>,
}

/// Where a transfer stands (the daemon's internally tagged enum).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DownloadStatus {
    #[default]
    Queued,
    InProgress {
        #[serde(default)]
        bytes_downloaded: u64,
        #[serde(default)]
        total_bytes: u64,
        #[serde(default)]
        speed_bytes_per_sec: u64,
    },
    Paused {
        #[serde(default)]
        bytes_downloaded: u64,
        #[serde(default)]
        total_bytes: u64,
    },
    Completed {
        #[serde(default)]
        bytes_downloaded: u64,
    },
    Cancelled,
    Failed {
        #[serde(default)]
        reason: String,
    },
    TimedOut,
    /// A state this client does not know yet: shown as it came.
    #[serde(other)]
    Unknown,
}

impl DownloadStatus {
    /// Still moving (or waiting): worth asking again.
    pub fn active(&self) -> bool {
        matches!(
            self,
            Self::Queued | Self::InProgress { .. } | Self::Paused { .. }
        )
    }

    pub fn finished(&self) -> bool {
        matches!(self, Self::Completed { .. })
    }
}

/// What the daemon is told about a file before a transfer starts, so its
/// own client shows the same facts.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DownloadMetadata {
    pub bitrate: Option<u32>,
    pub length_seconds: Option<u32>,
    pub peer_free_slots: Option<u8>,
    pub peer_upload_speed: Option<u32>,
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

    #[test]
    fn search_results_are_read() {
        let r: SearchResults = serde_json::from_str(
            r#"{"results":[{"username":"peer","slots":2,"speed":100000,"files":[
                {"name":"A\\B\\Track.flac","size":42,"attribs":{"0":1411,"1":245}},
                {"name":"x.mp3","size":7,"attribs":{"0":0}}
            ]}]}"#,
        )
        .unwrap();
        let peer = &r.results[0];
        assert_eq!(peer.username, "peer");
        assert_eq!(peer.slots, 2);
        assert_eq!(peer.files[0].basename(), "Track.flac");
        assert_eq!(peer.files[0].bitrate_kbps(), Some(1411));
        assert_eq!(peer.files[0].length_seconds(), Some(245));
        assert_eq!(peer.files[1].bitrate_kbps(), None, "variable bitrate");
        assert_eq!(peer.files[1].length_seconds(), None);
        assert_eq!(peer.files[1].basename(), "x.mp3");
    }

    #[test]
    fn transfer_states_are_read() {
        let s: DownloadStatus = serde_json::from_str(
            r#"{"state":"in_progress","bytes_downloaded":10,"total_bytes":40,
                "speed_bytes_per_sec":5}"#,
        )
        .unwrap();
        assert_eq!(
            s,
            DownloadStatus::InProgress {
                bytes_downloaded: 10,
                total_bytes: 40,
                speed_bytes_per_sec: 5
            }
        );
        assert!(s.active() && !s.finished());
        let s: DownloadStatus =
            serde_json::from_str(r#"{"state":"completed","bytes_downloaded":40}"#).unwrap();
        assert!(s.finished() && !s.active());
        let s: DownloadStatus =
            serde_json::from_str(r#"{"state":"failed","reason":"gone"}"#).unwrap();
        assert_eq!(
            s,
            DownloadStatus::Failed {
                reason: "gone".into()
            }
        );
        let s: DownloadStatus = serde_json::from_str(r#"{"state":"queued"}"#).unwrap();
        assert!(s.active());
        let s: DownloadStatus = serde_json::from_str(r#"{"state":"who_knows"}"#).unwrap();
        assert_eq!(s, DownloadStatus::Unknown);
    }
}
