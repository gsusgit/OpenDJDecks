//! The client against a fake daemon: a Unix socket that speaks the same
//! newline-delimited JSON-RPC 2.0 as `soulseek-rs daemon`.

#![cfg(unix)]

use od_soulseek::{Client, DownloadMetadata, DownloadStatus, Error};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

type Answer = Result<Value, (i64, String)>;

/// Serves `connections` connections from a fresh socket; `answer` answers
/// each request. Returns the temp dir (which holds the socket), its path and
/// the methods received.
fn fake<F>(
    name: &str,
    connections: usize,
    answer: F,
) -> (tempfile::TempDir, PathBuf, Arc<Mutex<Vec<String>>>)
where
    F: Fn(&str, &Value) -> Answer + Send + 'static,
{
    let dir = tempfile::Builder::new().prefix(name).tempdir().unwrap();
    let path = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for _ in 0..connections {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            serve(stream, &answer, &log);
        }
    });
    (dir, path, seen)
}

fn serve<F>(stream: UnixStream, answer: &F, seen: &Arc<Mutex<Vec<String>>>)
where
    F: Fn(&str, &Value) -> Answer,
{
    let mut writer = stream.try_clone().unwrap();
    let reader = BufReader::new(stream);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        seen.lock().unwrap().push(method.clone());
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let response = match answer(&method, &params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message, "data": { "exit": 1 } }
            }),
        };
        let mut out = serde_json::to_string(&response).unwrap();
        out.push('\n');
        if writer.write_all(out.as_bytes()).is_err() {
            return;
        }
        let _ = writer.flush();
    }
}

#[test]
fn status_reads_the_daemon() {
    let (_dir, path, seen) = fake("od-soulseek-status", 1, |method, _| match method {
        "auth" => Ok(json!({ "username": "gsus", "daemon_version": "19.1.0", "protocol": 2 })),
        "daemon.status" => Ok(json!({
            "username": "gsus",
            "daemon_version": "19.1.0",
            "protocol": 2,
            "download_dir": "/home/gsus/Downloads/Soulseek",
            "listen_port": 50000,
            "server": "server.slsknet.org:2242",
            "uptime_secs": 42,
            "clients": 2,
            "shared_folders": 1,
            "shared_files": 120,
            "session_loss": null,
            "future_field": true
        })),
        other => Err((-32601, format!("no such method: {other}"))),
    });
    let status = Client::new(&path).status().unwrap();
    assert_eq!(status.username, "gsus");
    assert_eq!(status.download_dir, "/home/gsus/Downloads/Soulseek");
    assert_eq!(status.clients, 2);
    assert!(!status.displaced() && !status.disconnected());
    // `auth` is the first request of every connection.
    assert_eq!(*seen.lock().unwrap(), vec!["auth", "daemon.status"]);
}

#[test]
fn an_error_frame_is_reported() {
    let (_dir, path, _) = fake("od-soulseek-error", 1, |method, _| match method {
        "auth" => Ok(json!({ "username": "gsus" })),
        _ => Err((-32601, "no such method".into())),
    });
    match Client::new(&path).status() {
        Err(Error::Rpc {
            method,
            code,
            message,
        }) => {
            assert_eq!(method, "daemon.status");
            assert_eq!(code, -32601);
            assert_eq!(message, "no such method");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_missing_daemon_says_where_it_looked() {
    let dir = tempfile::Builder::new()
        .prefix("od-soulseek-missing")
        .tempdir()
        .unwrap();
    let path = dir.path().join("nothing.sock");
    match Client::new(&path).status() {
        Err(Error::Unreachable(looked, _)) => assert_eq!(looked, path),
        other => panic!("expected the socket to be missing, got {other:?}"),
    }
}

#[test]
fn a_search_starts_and_its_results_are_read() {
    let (_dir, path, seen) = fake("od-soulseek-search", 2, |method, params| match method {
        "auth" => Ok(json!({ "username": "gsus" })),
        "search.start" => {
            assert_eq!(
                params.get("query").and_then(Value::as_str),
                Some("bicep glue")
            );
            Ok(json!({ "ok": true }))
        }
        "search.results" => Ok(json!({
            "results": [
                { "username": "one", "slots": 1, "speed": 1000, "files": [
                    { "name": "d\\a.flac", "size": 10, "attribs": { "0": 1411, "1": 240 } }
                ] },
                { "username": "two", "slots": 0, "speed": 900, "files": [] }
            ]
        })),
        other => Err((-32601, format!("no such method: {other}"))),
    });
    let client = Client::new(&path);
    client.start_search("bicep glue").unwrap();
    let results = client.search_results("bicep glue").unwrap();
    assert_eq!(results.results.len(), 2);
    assert_eq!(results.results[0].files[0].basename(), "a.flac");
    assert_eq!(results.results[0].files[0].bitrate_kbps(), Some(1411));
    assert_eq!(results.results[1].slots, 0, "the peer queues");
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["auth", "search.start", "auth", "search.results"]
    );
}

#[test]
fn downloads_queue_and_read_back() {
    let (_dir, path, seen) = fake("od-soulseek-download", 4, |method, params| match method {
        "auth" => Ok(json!({ "username": "gsus" })),
        "download.start" => {
            assert_eq!(params.get("username").and_then(Value::as_str), Some("peer"));
            assert_eq!(
                params.get("filename").and_then(Value::as_str),
                Some("a\\b.flac")
            );
            assert_eq!(params.get("size").and_then(Value::as_u64), Some(42));
            assert_eq!(
                params
                    .get("metadata")
                    .and_then(|m| m.get("bitrate"))
                    .and_then(Value::as_u64),
                Some(1411)
            );
            Ok(json!({
                "download": {
                    "username": "peer", "filename": "a\\b.flac", "size": 42,
                    "status": { "state": "queued" }, "queue_position": 3,
                    "download_directory": "/d", "token": 7
                }
            }))
        }
        "download.list" => Ok(json!({ "downloads": [
            { "username": "peer", "filename": "a\\b.flac", "size": 42,
              "status": { "state": "in_progress", "bytes_downloaded": 10,
                          "total_bytes": 42, "speed_bytes_per_sec": 5 },
              "download_directory": "/d" },
            { "username": "other", "filename": "x.mp3", "size": 1,
              "status": { "state": "completed", "bytes_downloaded": 1 },
              "download_directory": "/d" }
        ] })),
        "download.cancel" => {
            assert_eq!(params.get("username").and_then(Value::as_str), Some("peer"));
            Ok(json!({ "ok": true }))
        }
        "download.set_dir" => {
            assert_eq!(
                params.get("directory").and_then(Value::as_str),
                Some("/music/in")
            );
            Ok(json!({ "ok": true }))
        }
        other => Err((-32601, format!("no such method: {other}"))),
    });
    let client = Client::new(&path);
    let started = client
        .start_download(
            "peer",
            "a\\b.flac",
            42,
            DownloadMetadata {
                bitrate: Some(1411),
                length_seconds: Some(245),
                peer_free_slots: Some(1),
                peer_upload_speed: Some(1000),
            },
        )
        .unwrap();
    assert_eq!(started.queue_position, Some(3));
    assert!(started.status.active());

    let list = client.downloads().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(
        list[0].status,
        DownloadStatus::InProgress {
            bytes_downloaded: 10,
            total_bytes: 42,
            speed_bytes_per_sec: 5
        }
    );
    assert!(list[1].status.finished());

    client.cancel_download("peer", "a\\b.flac").unwrap();
    client.set_download_dir("/music/in").unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            "auth",
            "download.start",
            "auth",
            "download.list",
            "auth",
            "download.cancel",
            "auth",
            "download.set_dir"
        ]
    );
}

#[test]
fn notifications_before_the_answer_are_skipped() {
    let dir = tempfile::Builder::new()
        .prefix("od-soulseek-events")
        .tempdir()
        .unwrap();
    let path = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut writer = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream).lines();
        for _ in 0..2 {
            let Some(Ok(line)) = lines.next() else { return };
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                return;
            };
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            // A pushed event without an id, then the answer.
            let _ = writer.write_all(
                b"{\"jsonrpc\":\"2.0\",\"method\":\"event.download_status\",\"params\":{\"payload\":{}}}\n",
            );
            let result = if request.get("method").and_then(Value::as_str) == Some("auth") {
                json!({ "username": "gsus" })
            } else {
                json!({ "username": "gsus", "download_dir": "/d" })
            };
            let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
            let _ = writer.write_all(format!("{response}\n").as_bytes());
            let _ = writer.flush();
        }
    });
    let status = Client::new(&path).status().unwrap();
    assert_eq!(status.username, "gsus");
    assert_eq!(status.download_dir, "/d");
}
