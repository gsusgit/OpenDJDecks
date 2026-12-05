//! The wire: newline-delimited JSON-RPC 2.0 over a Unix socket, with `auth`
//! as the first request of every connection (the socket's permissions are
//! the proof; the token is for remote TCP clients, which this client does
//! not use).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long one call may take. Local calls answer in milliseconds; a
/// daemon that hangs must not hang the caller's thread forever.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Notifications the daemon may push before the answer to a request.
const SKIPPED_LINES: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the soulseek-rs daemon is not reachable at {}", .0.display())]
    Unreachable(PathBuf, #[source] std::io::Error),
    #[error("the daemon did not answer: {0}")]
    Io(#[source] std::io::Error),
    #[error("the daemon did not answer in time")]
    Timeout,
    #[error("the daemon answered something else than JSON-RPC: {0}")]
    Parse(String),
    #[error("the daemon refused {}: {}", .method, .message)]
    Rpc {
        method: String,
        code: i64,
        message: String,
    },
}

/// One control connection. The daemon shares searches and transfers across
/// its clients, so a connection may live for a single call.
pub(crate) struct Connection {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Connection {
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let stream =
            UnixStream::connect(path).map_err(|e| Error::Unreachable(path.to_path_buf(), e))?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(Error::Io)?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(Error::Io)?;
        let writer = stream.try_clone().map_err(Error::Io)?;
        Ok(Self {
            reader: BufReader::new(stream),
            writer,
            next_id: 1,
        })
    }

    /// Sends one request and reads its answer. Notifications (lines without
    /// an `id`) are skipped.
    pub(crate) fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&request).map_err(|e| Error::Parse(e.to_string()))?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).map_err(Error::Io)?;
        self.writer.flush().map_err(Error::Io)?;
        for _ in 0..SKIPPED_LINES {
            let answer = self.read_line()?;
            // Another answer, or a pushed notification.
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = answer.get("error") {
                return Err(Error::Rpc {
                    method: method.to_string(),
                    code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given")
                        .to_string(),
                });
            }
            return Ok(answer.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(Error::Parse("no answer to the request".into()))
    }

    fn read_line(&mut self) -> Result<Value, Error> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Error::Timeout,
                _ => Error::Io(e),
            })?;
        if n == 0 {
            return Err(Error::Io(std::io::Error::from(
                std::io::ErrorKind::UnexpectedEof,
            )));
        }
        serde_json::from_str(line.trim_end()).map_err(|e| Error::Parse(e.to_string()))
    }
}
