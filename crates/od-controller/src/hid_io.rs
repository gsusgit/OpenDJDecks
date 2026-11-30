//! USB HID controllers on Linux, through hidraw: finding them by USB IDs,
//! reading their input reports on a thread of their own and writing output
//! reports (lights, [`HidWriter`]).
//!
//! A mapping without lights opens the node read-only. With lights it is
//! opened for reading and writing; without write permission it falls back
//! to read-only and the lights stay dark. No feature reports are sent.
//!
//! A user needs read (and for lights write) access to `/dev/hidrawN`; on
//! most desktops a udev rule with `TAG+="uaccess"` for the controller's USB
//! IDs gives it to the person at the seat.

use crossbeam_channel::Sender;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

/// A hidraw node of a USB device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidrawDevice {
    /// Node name, `hidraw11`.
    pub node: String,
    /// `/dev/hidraw11`.
    pub path: PathBuf,
    pub vendor_id: u16,
    pub product_id: u16,
    /// The kernel's name for the device (`HID_NAME`).
    pub name: Option<String>,
}

/// The hidraw nodes of USB devices present, by node name.
pub fn list_hidraw() -> Vec<HidrawDevice> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/class/hidraw") else {
        return out;
    };
    for e in rd.flatten() {
        let node = e.file_name().to_string_lossy().into_owned();
        let Ok(uevent) = std::fs::read_to_string(e.path().join("device/uevent")) else {
            continue;
        };
        let Some((vendor_id, product_id)) = parse_hid_id(&uevent) else {
            continue;
        };
        let name = uevent
            .lines()
            .find_map(|l| l.strip_prefix("HID_NAME="))
            .map(str::to_string);
        out.push(HidrawDevice {
            path: Path::new("/dev").join(&node),
            node,
            vendor_id,
            product_id,
            name,
        });
    }
    out.sort_by(|a, b| a.node.cmp(&b.node));
    out
}

/// USB vendor and product ID from a hidraw device's `uevent`
/// (`HID_ID=0003:000017CC:00002420`; bus 3 is USB).
pub(crate) fn parse_hid_id(uevent: &str) -> Option<(u16, u16)> {
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = id.trim().split(':');
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let vid = u32::from_str_radix(parts.next()?, 16).ok()?;
    let pid = u32::from_str_radix(parts.next()?, 16).ok()?;
    (bus == 3).then_some((u16::try_from(vid).ok()?, u16::try_from(pid).ok()?))
}

/// What a reader thread sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HidIn {
    /// One input report, report ID first; `stamp_us` counts from the start
    /// of the process's HID reading.
    Report {
        node: String,
        stamp_us: u64,
        bytes: Vec<u8>,
    },
    /// The device went away (unplugged) or cannot be read any more.
    Gone { node: String, error: String },
}

fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Reads one hidraw node on its own thread until dropped.
pub struct HidReader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// How long one wait for a report lasts before the thread looks at its stop
/// flag again.
const POLL_MS: i32 = 100;

/// Largest report read at once; longer reports are cut.
const MAX_REPORT: usize = 1024;

/// Writes whole output reports (report ID first) to a hidraw node.
pub struct HidWriter {
    file: std::fs::File,
}

impl HidWriter {
    /// Writes one report. A full device queue is `WouldBlock`.
    pub fn write(&self, report: &[u8]) -> std::io::Result<()> {
        let n = (&self.file).write(report)?;
        if n != report.len() {
            return Err(std::io::Error::other(format!(
                "short write: {n} of {} bytes",
                report.len()
            )));
        }
        Ok(())
    }
}

fn open_node(path: &Path, write: bool) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
}

impl HidReader {
    /// Opens `dev` read-only and starts reading. Fails if the node cannot be
    /// opened (missing permission, gone).
    pub fn open(dev: &HidrawDevice, tx: Sender<HidIn>) -> std::io::Result<Self> {
        let file = open_node(&dev.path, false)?;
        Self::start(dev, file, tx)
    }

    /// Opens `dev` for reading and writing and starts reading; the writer
    /// is `None` when only reading is allowed.
    pub fn open_rw(
        dev: &HidrawDevice,
        tx: Sender<HidIn>,
    ) -> std::io::Result<(Self, Option<HidWriter>)> {
        match open_node(&dev.path, true) {
            Ok(file) => {
                let writer = file.try_clone().ok().map(|file| HidWriter { file });
                Ok((Self::start(dev, file, tx)?, writer))
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                tracing::warn!(
                    "{}: no write access, the controller's lights stay off",
                    dev.path.display()
                );
                Ok((Self::open(dev, tx)?, None))
            }
            Err(e) => Err(e),
        }
    }

    fn start(dev: &HidrawDevice, mut file: std::fs::File, tx: Sender<HidIn>) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let node = dev.node.clone();
        let flag = stop.clone();
        epoch();
        let thread = std::thread::Builder::new()
            .name(format!("od-hid-{node}"))
            .spawn(move || {
                let mut buf = vec![0u8; MAX_REPORT];
                let fd = file.as_raw_fd();
                while !flag.load(Ordering::Relaxed) {
                    let mut pfd = libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one valid pollfd for a descriptor this thread
                    // owns through `file`.
                    let r = unsafe { libc::poll(&mut pfd, 1, POLL_MS) };
                    if r < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        let _ = tx.send(HidIn::Gone {
                            node,
                            error: e.to_string(),
                        });
                        return;
                    }
                    if r == 0 {
                        continue;
                    }
                    if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
                        && pfd.revents & libc::POLLIN == 0
                    {
                        let _ = tx.send(HidIn::Gone {
                            node,
                            error: "device closed".into(),
                        });
                        return;
                    }
                    match file.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            let stamp_us = epoch().elapsed().as_micros() as u64;
                            let _ = tx.send(HidIn::Report {
                                node: node.clone(),
                                stamp_us,
                                bytes: buf[..n].to_vec(),
                            });
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                            ) => {}
                        Err(e) => {
                            let _ = tx.send(HidIn::Gone {
                                node,
                                error: e.to_string(),
                            });
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for HidReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_usb_ids_from_uevent() {
        let u = "DRIVER=hid-generic\nHID_ID=0003:000017CC:00002420\nHID_NAME=Some mixer\n";
        assert_eq!(parse_hid_id(u), Some((0x17CC, 0x2420)));
        // Bluetooth (bus 5) and broken lines are not USB devices.
        assert_eq!(parse_hid_id("HID_ID=0005:0000046D:0000B023\n"), None);
        assert_eq!(parse_hid_id("HID_ID=0003:zz:1\n"), None);
        assert_eq!(parse_hid_id("DRIVER=hid-generic\n"), None);
    }
}
