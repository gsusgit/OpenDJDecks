//! Background work with its own library connections: adding music and
//! analysing tracks. Results reach the UI through the library itself (the
//! UI polls the change log) plus small progress messages.

use crossbeam_channel::{Receiver, Sender, unbounded};
use od_core::{DataSource, TrackId};
use od_library::{Library, NewTrack};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum WorkerEvent {
    ImportProgress { done: usize, total: usize },
    ImportFinished { added: usize, failed: usize },
    /// The folder watcher removed tracks whose files were deleted or moved
    /// out of the music folders.
    TracksRemoved { removed: usize },
    AnalysisProgress { done: usize, total: usize },
    AnalysisIdle,
    Message(String),
    /// The sample tracks of the first-start guide are written and added.
    SamplesDone,
    /// The encrypted library import started: its dialog can close.
    EncryptedImportStarted,
    /// The encrypted library import was refused (shown in its dialog).
    EncryptedImportFailed(String),
    /// A reviewed library import finished (the error text if it stopped).
    ReviewedImportDone(Result<(), String>),
}

/// Collects supported audio files below `root`.
pub fn scan(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in read.flatten() {
            let p = e.path();
            let name = e.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(p),
                Ok(t) if t.is_file() && od_core::AudioFormat::is_supported_extension(&p) => {
                    out.push(p)
                }
                _ => {}
            }
        }
    }
    out.sort();
    out
}

/// Adds one audio file to the library (probe, content hash, tags,
/// artwork) and returns its id; an already known path returns its id.
/// Used by ADD MUSIC and by loading a file from the Explorer.
pub fn import_file(lib: &mut Library, path: &Path) -> anyhow::Result<TrackId> {
    if let Some(t) = lib.track_by_path(path)? {
        return Ok(t.id);
    }
    let info = od_decode::probe(path)?;
    let hash = od_decode::content_hash(path)?;
    Ok(lib.add_track(&NewTrack {
        path: path.to_path_buf(),
        content_hash: hash,
        file_size: std::fs::metadata(path)?.len(),
        format: info.format,
        duration: info.duration.unwrap_or(0.0),
        sample_rate: info.sample_rate,
        channels: info.channels,
        bit_rate: info.bit_rate_kbps,
        bits_per_sample: info.bits_per_sample,
        tags: info.tags,
        artwork: info.artwork,
    })?)
}

/// Meta key with the music folders of the library: a JSON array of
/// absolute paths. Absent until a folder is added.
pub const ROOTS_META: &str = "library.roots";

/// The stored music folders (empty when none or unreadable).
pub fn load_roots(lib: &Library) -> Vec<PathBuf> {
    lib.meta(ROOTS_META)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.into_iter().map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// Adds `dir` to `roots`: without a trailing slash or `.` parts (never
/// resolving symlinks, so it stays comparable with the stored track
/// paths). A folder inside a stored one is already covered; a folder
/// holding stored ones replaces them.
fn add_root(roots: &mut Vec<PathBuf>, dir: &Path) {
    let dir: PathBuf = dir.components().collect();
    if !dir.is_absolute() || roots.iter().any(|r| dir.starts_with(r)) {
        return;
    }
    roots.retain(|r| !r.starts_with(&dir));
    roots.push(dir);
}

/// Stores the folders just added as music folders of the library.
fn remember_roots(lib: &mut Library, dirs: &[PathBuf]) {
    let mut roots = load_roots(lib);
    for d in dirs {
        add_root(&mut roots, d);
    }
    let json: Vec<String> = roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
    let saved = serde_json::to_string(&json)
        .map_err(anyhow::Error::from)
        .and_then(|s| lib.set_meta(ROOTS_META, &s).map_err(anyhow::Error::from));
    if let Err(e) = saved {
        tracing::warn!(error = %e, "cannot store the music folders");
    }
}

/// Lowers the calling thread to idle CPU and I/O priority, so that a
/// background scan never takes time from the audio threads (Linux only).
#[cfg(target_os = "linux")]
pub(crate) fn lower_priority() {
    // SAFETY: plain system calls on the calling thread with valid arguments.
    unsafe {
        let param = libc::sched_param { sched_priority: 0 };
        if libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) != 0 {
            tracing::debug!("cannot set SCHED_IDLE for the folder scan");
        }
        // I/O class "idle" (3, shifted by 13 bits) for this thread (who 1,
        // id 0); it only takes effect with a scheduler that honours it.
        libc::syscall(
            libc::SYS_ioprio_set,
            1 as libc::c_long,
            0 as libc::c_long,
            (3 << 13) as libc::c_long,
        );
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn lower_priority() {}

/// Once after start-up: imports the audio files that are in the stored
/// music folders (`library.roots`) but not in the library. Folders that are
/// not there (a disk that is not mounted) are skipped. One thread at idle
/// priority; when something was added it ends with one `ImportFinished`
/// (the UI reloads the list), otherwise it sends nothing.
pub fn spawn_startup_scan(
    library_path: PathBuf,
    events: Sender<WorkerEvent>,
    wake_analysis: Sender<()>,
) {
    std::thread::Builder::new()
        .name("od-rescan".into())
        .spawn(move || {
            lower_priority();
            // Let the window and the decks come up first.
            std::thread::sleep(Duration::from_secs(3));
            let Ok(mut lib) = Library::open(&library_path) else {
                return;
            };
            let roots = load_roots(&lib);
            if roots.is_empty() {
                return;
            }
            let known = match lib.track_paths() {
                Ok(k) => k,
                Err(e) => {
                    tracing::warn!(error = %e, "start-up scan: cannot read the library");
                    return;
                }
            };
            let (mut added, mut failed) = (0usize, 0usize);
            for root in &roots {
                if !root.is_dir() {
                    tracing::info!(root = %root.display(), "start-up scan: folder not available, skipped");
                    continue;
                }
                for path in scan(root) {
                    if known.contains(&*path.to_string_lossy()) {
                        continue;
                    }
                    match import_file(&mut lib, &path) {
                        Ok(_) => added += 1,
                        Err(e) => {
                            failed += 1;
                            tracing::warn!(path = %path.display(), error = %e, "start-up scan: import failed");
                        }
                    }
                }
            }
            tracing::info!(added, failed, "start-up scan done");
            if added > 0 {
                let _ = events.send(WorkerEvent::ImportFinished { added, failed });
                let _ = wake_analysis.send(());
            }
        })
        .ok();
}

/// Imports the audio files that downloads just finished (Soulseek) into the
/// library: one thread at idle priority, like the start-up scan. A path that
/// is already in the library is skipped (the download folder is inside a
/// stored music folder, so a later scan must not add it twice either). A
/// file the daemon is still moving into place is waited for (up to 10 s).
/// When something was added or failed it ends with one `ImportFinished`.
pub fn spawn_import_downloads(
    library_path: PathBuf,
    paths: Vec<PathBuf>,
    events: Sender<WorkerEvent>,
    wake_analysis: Sender<()>,
) {
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| od_core::AudioFormat::is_supported_extension(p))
        .collect();
    if paths.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("od-dl-import".into())
        .spawn(move || {
            lower_priority();
            let Ok(mut lib) = Library::open(&library_path) else {
                return;
            };
            let (mut added, mut failed) = (0usize, 0usize);
            for path in paths {
                for _ in 0..10 {
                    if path.is_file() {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                if !path.is_file() {
                    tracing::warn!(path = %path.display(), "download import: file not found");
                    continue;
                }
                if lib.track_by_path(&path).ok().flatten().is_some() {
                    continue;
                }
                match import_file(&mut lib, &path) {
                    Ok(_) => added += 1,
                    Err(e) => {
                        failed += 1;
                        tracing::warn!(path = %path.display(), error = %e, "download import failed");
                    }
                }
            }
            if added + failed > 0 {
                let _ = events.send(WorkerEvent::ImportFinished { added, failed });
                if added > 0 {
                    let _ = wake_analysis.send(());
                }
            }
        })
        .ok();
}

/// Adds every audio file below `roots` to the library (in a thread) and
/// remembers them as music folders.
pub fn spawn_import(
    library_path: PathBuf,
    roots: Vec<PathBuf>,
    events: Sender<WorkerEvent>,
    wake_analysis: Sender<()>,
) {
    std::thread::spawn(move || {
        let mut lib = match Library::open(&library_path) {
            Ok(l) => l,
            Err(e) => {
                let _ = events.send(WorkerEvent::Message(format!("Cannot open library: {e}")));
                return;
            }
        };
        remember_roots(&mut lib, &roots);
        // The live folder watcher follows the new folder from now on.
        crate::folder_watch::sync_roots();
        let files: Vec<PathBuf> = roots.iter().flat_map(|r| scan(r)).collect();
        let total = files.len();
        let (mut added, mut failed) = (0, 0);
        for (i, path) in files.iter().enumerate() {
            if lib.track_by_path(path).ok().flatten().is_some() {
                continue;
            }
            let result = import_file(&mut lib, path).map(|_| ());
            match result {
                Ok(()) => added += 1,
                Err(e) => {
                    failed += 1;
                    tracing::warn!(path = %path.display(), error = %e, "import failed");
                }
            }
            if i % 8 == 0 || i + 1 == total {
                let _ = events.send(WorkerEvent::ImportProgress { done: i + 1, total });
            }
            if added % 32 == 1 {
                let _ = wake_analysis.send(());
            }
        }
        let _ = events.send(WorkerEvent::ImportFinished { added, failed });
        let _ = wake_analysis.send(());
    });
}

/// Analysis settings shared with the worker (Preferences > Analysis).
#[derive(Clone, Debug)]
pub struct AnalysisControl {
    pub options: od_analysis::AnalysisOptions,
    pub detect_key: bool,
    /// Analyse every track that needs it; otherwise only `requested`.
    pub auto: bool,
    /// Place the user's learned cue pattern on analysed tracks without cues
    /// (`od_library::autocue`).
    pub auto_cues: bool,
    pub requested: Vec<TrackId>,
}

/// Analyses tracks whose analysis is missing or outdated, forever.
pub struct AnalysisWorker {
    pub wake: Sender<()>,
    pub control: Arc<Mutex<AnalysisControl>>,
    stop: Arc<AtomicBool>,
    /// While decks play: only tracks asked for by hand are analysed.
    paused: Arc<AtomicBool>,
}

impl AnalysisWorker {
    pub fn start(
        library_path: PathBuf,
        control: AnalysisControl,
        events: Sender<WorkerEvent>,
    ) -> Self {
        let lite = control.options.lite;
        let control = Arc::new(Mutex::new(control));
        let control2 = control.clone();
        let (wake_tx, wake_rx): (Sender<()>, Receiver<()>) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let paused = Arc::new(AtomicBool::new(false));
        let paused2 = paused.clone();
        std::thread::Builder::new()
            .name("od-analysis".into())
            .spawn(move || {
                let Ok(mut lib) = Library::open(&library_path) else {
                    return;
                };
                let threads = if lite {
                    1
                } else {
                    std::thread::available_parallelism()
                        .map(|n| n.get().saturating_sub(2).max(1))
                        .unwrap_or(2)
                };
                let pool = rayon::ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .build()
                    .expect("analysis pool");
                while !stop2.load(Ordering::Relaxed) {
                    let hold = paused2.load(Ordering::Relaxed);
                    let (opts, detect_key, auto_cues, todo) = {
                        let mut c = control2.lock().unwrap_or_else(|e| e.into_inner());
                        let requested = std::mem::take(&mut c.requested);
                        // Asked-for tracks (a deck loaded them) come first.
                        let todo = if c.auto && !hold {
                            let mut todo = requested;
                            for id in lib
                                .tracks_needing_analysis(od_analysis::ANALYSIS_VERSION)
                                .unwrap_or_default()
                            {
                                if !todo.contains(&id) {
                                    todo.push(id);
                                }
                            }
                            todo
                        } else {
                            requested
                        };
                        (c.options.clone(), c.detect_key, c.auto_cues, todo)
                    };
                    if todo.is_empty() && hold {
                        // Decks play: the automatic batch waits (not idle).
                        let _ = wake_rx.recv_timeout(Duration::from_millis(500));
                        continue;
                    }
                    if todo.is_empty() {
                        let _ = events.send(WorkerEvent::AnalysisIdle);
                        let _ = wake_rx.recv_timeout(Duration::from_secs(30));
                        continue;
                    }
                    let total = todo.len();
                    let mut done = 0;
                    // The cue pattern, learned once per batch when needed.
                    let mut pattern: Option<Option<od_library::autocue::CuePattern>> = None;
                    let per = threads * 2;
                    for (n, chunk) in todo.chunks(per).enumerate() {
                        if stop2.load(Ordering::Relaxed) {
                            return;
                        }
                        // Decks started: an automatic batch stops here. So
                        // does any batch when a deck asks for a track: it is
                        // taken first in the next round.
                        if !hold && paused2.load(Ordering::Relaxed) {
                            break;
                        }
                        if done > 0 {
                            let mut c = control2.lock().unwrap_or_else(|e| e.into_inner());
                            if !c.requested.is_empty() {
                                // The rest of this batch follows them.
                                for id in &todo[n * per..] {
                                    if !c.requested.contains(id) {
                                        c.requested.push(*id);
                                    }
                                }
                                break;
                            }
                        }
                        let paths: Vec<_> = chunk
                            .iter()
                            .filter_map(|id| lib.track(*id).ok().map(|t| (*id, t.path)))
                            .collect();
                        let results: Vec<_> = pool.install(|| {
                            use rayon::prelude::*;
                            paths
                                .par_iter()
                                .map(|(id, p)| (*id, od_analysis::analyze_file(p, &opts)))
                                .collect()
                        });
                        for (id, r) in results {
                            match r {
                                Ok(mut a) => {
                                    if !detect_key {
                                        a.key = None;
                                    }
                                    let _ = lib.store_analysis(id, &a, DataSource::Analysis);
                                    if auto_cues && lib.cues(id).is_ok_and(|c| c.is_empty()) {
                                        let p = pattern.get_or_insert_with(|| {
                                            lib.learn_cue_pattern().ok().flatten()
                                        });
                                        if let Some(p) = p {
                                            // One undo step per track.
                                            let _ = lib.set_cues_like(id, p);
                                        }
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!(track = %id, error = %e, "analysis failed");
                                    let _ = lib.set_missing(
                                        id,
                                        !lib.track(id).map(|t| t.path.exists()).unwrap_or(false),
                                    );
                                    // Mark as analysed with an empty result so it is not retried forever.
                                    let _ = lib.store_analysis(
                                        id,
                                        &od_core::TrackAnalysis {
                                            analysis_version: od_analysis::ANALYSIS_VERSION,
                                            ..Default::default()
                                        },
                                        DataSource::Analysis,
                                    );
                                }
                            }
                            done += 1;
                        }
                        let _ = events.send(WorkerEvent::AnalysisProgress { done, total });
                    }
                }
            })
            .expect("analysis thread");
        Self {
            wake: wake_tx,
            control,
            stop,
            paused,
        }
    }

    /// Holds the automatic analysis (decks play); tracks asked for by hand
    /// still run.
    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
}

impl Drop for AnalysisWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.send(());
    }
}

#[cfg(test)]
mod tests {
    /// Importing a file adds it with its audio facts; importing it again
    /// finds the same track.
    #[test]
    fn import_adds_each_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("music/a.wav");
        crate::ui_tests::harness::write_wav(&path, 2.0, 440.0);
        let mut lib = od_library::Library::open(&dir.path().join("lib/library.sqlite")).unwrap();
        let id = super::import_file(&mut lib, &path).unwrap();
        assert_eq!(
            super::import_file(&mut lib, &path).unwrap(),
            id,
            "a second import finds the track"
        );
        let t = lib.track(id).unwrap();
        assert!(
            t.duration > 1.9 && t.sample_rate > 0,
            "duration and sample rate are read: {} s, {} Hz",
            t.duration,
            t.sample_rate
        );
        assert_eq!(lib.track_count().unwrap(), 1);
    }
}
