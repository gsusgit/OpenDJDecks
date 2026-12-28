//! Which clients have the daemon open, so the last one to close stops it.
//!
//! OpenDJDecks talks to the daemon over short connections, so the daemon's
//! own count of attached connections cannot tell whether an app is open.
//! Instead every client that uses the daemon writes its process id as a file
//! in `clients/` beside the daemon's socket, and removes it when it closes.
//! soulseek-rs uses the same directory and the same rule.

use std::path::{Path, PathBuf};

/// The directory of client process ids beside `socket`.
#[must_use]
pub fn clients_dir(socket: &Path) -> PathBuf {
    socket
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("clients")
}

/// Record this process as a client of the daemon at `socket`.
pub fn register(socket: &Path) {
    let dir = clients_dir(socket);
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(std::process::id().to_string()), b"");
    }
}

/// Forget this process, drop clients that are gone, and say whether no other
/// live client is left (so the caller may stop the daemon).
#[must_use]
pub fn leave(socket: &Path) -> bool {
    let dir = clients_dir(socket);
    let me = std::process::id();
    let _ = std::fs::remove_file(dir.join(me.to_string()));
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return true;
    };
    let mut others = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        if alive(pid) {
            others = true;
        } else {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    !others
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

/// Elsewhere `/proc` may not exist: ask `kill -0`, which signals nothing.
#[cfg(not(target_os = "linux"))]
fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_or(true, |s| s.success())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_last_live_client_is_told_to_stop_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        register(&socket);
        // A client that crashed leaves its file behind; it does not count.
        std::fs::write(clients_dir(&socket).join(u32::MAX.to_string()), b"")
            .unwrap();
        assert!(leave(&socket));
        assert!(!clients_dir(&socket).join(u32::MAX.to_string()).exists());
    }

    #[test]
    fn another_live_client_keeps_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        register(&socket);
        // The parent of this test process is alive.
        let parent = std::os::unix::process::parent_id();
        std::fs::write(clients_dir(&socket).join(parent.to_string()), b"")
            .unwrap();
        assert!(!leave(&socket));
    }
}
