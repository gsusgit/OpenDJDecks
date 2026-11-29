//! HID monitor (Linux): reads a USB HID controller that a bundled mapping
//! names by USB IDs and prints every control that changes, with the actions
//! the mapping makes of it. Only reads; nothing is sent to the device.
//!
//! ```text
//! cargo run -p od-controller --example hid_monitor
//! cargo run -p od-controller --example hid_monitor -- --mapping mappings/controllers/mx2.toml --seconds 30
//! ```
//!
//! Options:
//! - `--mapping <file>`: use only this mapping file (default: all in `mappings/`).
//! - `--seconds <n>`: stop after n seconds (default: run until Ctrl+C).
//! - `--raw`: also print every report that changed, as hex.
//!
//! Use it on real hardware to confirm entries marked `verify = true`.

#[cfg(target_os = "linux")]
fn main() {
    use od_controller::hid_io::{HidIn, HidReader, list_hidraw};
    use od_controller::midi::hex;
    use od_controller::{ControllerSession, Mapping};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let mut args = std::env::args().skip(1);
    let mut mapping_file = None;
    let mut seconds: Option<u64> = None;
    let mut raw = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mapping" => mapping_file = args.next(),
            "--seconds" => seconds = args.next().and_then(|s| s.parse().ok()),
            "--raw" => raw = true,
            "-h" | "--help" => {
                println!("usage: hid_monitor [--mapping FILE] [--seconds N] [--raw]");
                return;
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    let loaded = match &mapping_file {
        Some(f) => vec![(f.into(), Mapping::load(std::path::Path::new(f)))],
        None => Mapping::load_dir(&od_controller::bundled_mappings_dir()),
    };
    let mappings: Vec<Arc<Mapping>> = loaded
        .into_iter()
        .filter_map(|(path, r): (std::path::PathBuf, _)| match r {
            Ok(m) if m.is_hid() => Some(Arc::new(m)),
            Ok(_) => None,
            Err(e) => {
                eprintln!("mapping {}: {e}", path.display());
                None
            }
        })
        .collect();
    if mappings.is_empty() {
        eprintln!("no HID mapping");
        return;
    }
    let Some((dev, m)) = list_hidraw().into_iter().find_map(|d| {
        mappings
            .iter()
            .find(|m| m.matches_usb(d.vendor_id, d.product_id))
            .map(|m| (d, m.clone()))
    }) else {
        eprintln!("no controller with the USB IDs of a HID mapping is plugged in");
        return;
    };
    println!(
        "{} ({}) on {}: {} HID inputs, {} to verify",
        m.device().name,
        m.device().id,
        dev.path.display(),
        m.hid_inputs.len(),
        m.unverified().len()
    );
    let (tx, rx) = crossbeam_channel::unbounded();
    let _reader = match HidReader::open(&dev, tx) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("open {}: {e}", dev.path.display());
            return;
        }
    };
    let mut session = ControllerSession::new(m);
    let mut last: HashMap<u8, Vec<u8>> = HashMap::new();
    let mut counts: HashMap<u8, u64> = HashMap::new();
    let start = Instant::now();
    loop {
        if seconds.is_some_and(|s| start.elapsed() >= Duration::from_secs(s)) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(HidIn::Report {
                stamp_us, bytes, ..
            }) => {
                let Some(&id) = bytes.first() else { continue };
                *counts.entry(id).or_default() += 1;
                let changed = last.get(&id) != Some(&bytes);
                if raw && changed {
                    println!("{:>10} us  in  {}", stamp_us, hex(&bytes));
                }
                last.insert(id, bytes.clone());
                for h in session.handle_hid_report(&bytes).hits {
                    let note = h
                        .suppressed
                        .map(|s| format!(" (not sent: {s})"))
                        .unwrap_or_default();
                    println!("{:>10} us  {}: {:?}{note}", stamp_us, h.binding, h.action);
                }
            }
            Ok(HidIn::Gone { error, .. }) => {
                eprintln!("device gone: {error}");
                break;
            }
            Err(_) => {}
        }
    }
    let mut ids: Vec<_> = counts.into_iter().collect();
    ids.sort();
    for (id, n) in ids {
        println!("report 0x{id:02X}: {n} reports");
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("HID controllers are read on Linux only so far");
}
