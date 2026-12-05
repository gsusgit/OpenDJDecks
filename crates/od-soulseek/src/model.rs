//! The daemon's answers, as far as this client reads them. Unknown fields
//! are ignored, so a newer soulseek-rs keeps working with an older client.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Counts the daemon sometimes sends as decimals (or as strings): read them
/// as whole numbers instead of rejecting the answer. Decimals are rounded to
/// the nearest integer, negatives read as 0, and values past the field's
/// width clamp at its maximum.
mod num {
    use serde::{Deserialize, Deserializer};
    use serde_json::Value;
    use std::collections::BTreeMap;

    /// The number a JSON value stands for: integers, decimals and numeric
    /// strings all count; anything else reads as none.
    fn as_f64(value: Value) -> Option<f64> {
        match value {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// The nearest whole number, never negative and never past `u64::MAX`.
    fn whole(value: Value) -> u64 {
        match as_f64(value) {
            Some(n) if n.is_finite() => n.round().clamp(0.0, u64::MAX as f64) as u64,
            _ => 0,
        }
    }

    pub(crate) fn u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        Ok(whole(Value::deserialize(d)?))
    }

    pub(crate) fn u32<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        Ok(whole(Value::deserialize(d)?).min(u64::from(u32::MAX)) as u32)
    }

    pub(crate) fn u32_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
        Ok(Option::<Value>::deserialize(d)?.map(|v| whole(v).min(u64::from(u32::MAX)) as u32))
    }

    pub(crate) fn u16_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u16>, D::Error> {
        Ok(Option::<Value>::deserialize(d)?.map(|v| whole(v).min(u64::from(u16::MAX)) as u16))
    }

    /// A map whose values may come with decimals, as `attribs` sometimes do.
    pub(crate) fn u64_map<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<String, u64>, D::Error> {
        let map = BTreeMap::<String, Value>::deserialize(d)?;
        Ok(map.into_iter().map(|(k, v)| (k, whole(v))).collect())
    }
}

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
    #[serde(default, deserialize_with = "num::u32")]
    pub protocol: u32,
    /// Where finished transfers land, on the daemon's host.
    pub download_dir: String,
    /// The port peers reach this machine on, if the listener is on.
    #[serde(default, deserialize_with = "num::u16_opt")]
    pub listen_port: Option<u16>,
    /// The Soulseek server in use.
    pub server: Option<String>,
    #[serde(default, deserialize_with = "num::u64")]
    pub uptime_secs: u64,
    /// Control connections attached to the daemon (this one included).
    #[serde(default, deserialize_with = "num::u32")]
    pub clients: u32,
    /// `"displaced"` (another login with the same account; terminal) or
    /// `"disconnected"` (the daemon reconnects by itself).
    pub session_loss: Option<String>,
    #[serde(default, deserialize_with = "num::u32")]
    pub shared_folders: u32,
    #[serde(default, deserialize_with = "num::u64")]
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
    #[serde(default, deserialize_with = "num::u32")]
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
    #[serde(default, deserialize_with = "num::u64")]
    pub size: u64,
    /// Soulseek attribute codes: 0 = bitrate in kbps (0 = variable),
    /// 1 = length in seconds.
    #[serde(default, deserialize_with = "num::u64_map")]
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
    #[serde(default, deserialize_with = "num::u64")]
    pub size: u64,
    pub status: DownloadStatus,
    /// The position in the peer's queue, when it makes you queue.
    #[serde(default, deserialize_with = "num::u32_opt")]
    pub queue_position: Option<u32>,
    /// Where the file lands, on the daemon's host.
    pub download_directory: String,
    #[serde(default, deserialize_with = "num::u32_opt")]
    pub token: Option<u32>,
}

/// Where a transfer stands (the daemon's internally tagged enum).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DownloadStatus {
    #[default]
    Queued,
    InProgress {
        #[serde(default, deserialize_with = "num::u64")]
        bytes_downloaded: u64,
        #[serde(default, deserialize_with = "num::u64")]
        total_bytes: u64,
        #[serde(default, deserialize_with = "num::u64")]
        speed_bytes_per_sec: u64,
    },
    Paused {
        #[serde(default, deserialize_with = "num::u64")]
        bytes_downloaded: u64,
        #[serde(default, deserialize_with = "num::u64")]
        total_bytes: u64,
    },
    Completed {
        #[serde(default, deserialize_with = "num::u64")]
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
    fn decimals_are_rounded_to_whole_numbers() {
        // The daemon sometimes advertises speed and sizes as decimals.
        let r: SearchResults = serde_json::from_str(
            r#"{"results":[{"username":"peer","speed":4673970.9825252425,"files":[
                {"name":"x.flac","size":42.0,"attribs":{"0":320.0,"1":245.5}}
            ]}]}"#,
        )
        .unwrap();
        let peer = &r.results[0];
        assert_eq!(peer.speed, 4673971);
        assert_eq!(peer.files[0].size, 42);
        assert_eq!(peer.files[0].bitrate_kbps(), Some(320));
        assert_eq!(peer.files[0].length_seconds(), Some(246));

        let s: DownloadStatus = serde_json::from_str(
            r#"{"state":"in_progress","bytes_downloaded":1.5,
                "total_bytes":"4","speed_bytes_per_sec":2.6}"#,
        )
        .unwrap();
        assert_eq!(
            s,
            DownloadStatus::InProgress {
                bytes_downloaded: 2,
                total_bytes: 4,
                speed_bytes_per_sec: 3
            }
        );

        // Negatives and overflow clamp instead of failing the whole answer.
        let s: DownloadStatus =
            serde_json::from_str(r#"{"state":"completed","bytes_downloaded":-3.7}"#).unwrap();
        assert_eq!(
            s,
            DownloadStatus::Completed {
                bytes_downloaded: 0
            }
        );
        let d: Download =
            serde_json::from_str(r#"{"token":18446744073709551616.0,"queue_position":2.4}"#)
                .unwrap();
        assert_eq!(d.token, Some(u32::MAX));
        assert_eq!(d.queue_position, Some(2));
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
