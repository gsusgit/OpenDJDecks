//! [Block 6] Live folder watcher: new audio files that appear in the stored
//! music folders (`library.roots`) while the app runs are added to the
//! library; files moved or renamed there keep their track; files deleted
//! there, or moved out of the folders, leave the library.
//!
//! One thread (`od-watch`, idle priority) owns the watcher and a library
//! connection and sleeps until the kernel (inotify) sends an event, so
//! nothing runs while nothing changes. Only while a stored folder is not
//! watched (a disk that is not connected, which is normal) does it look
//! every few seconds whether the folder is back. Linux only: elsewhere the
//! functions do nothing and the start-up scan stays the only source of new
//! files.

#[cfg(target_os = "linux")]
pub use imp::{spawn_folder_watcher, stop_folder_watcher, sync_roots};

#[cfg(not(target_os = "linux"))]
pub fn spawn_folder_watcher(
    _library_path: std::path::PathBuf,
    _events: crossbeam_channel::Sender<crate::workers::WorkerEvent>,
    _wake_analysis: crossbeam_channel::Sender<()>,
) {
}
#[cfg(not(target_os = "linux"))]
pub fn stop_folder_watcher() {}
#[cfg(not(target_os = "linux"))]
pub fn sync_roots() {}

#[cfg(target_os = "linux")]
mod imp {
    use crate::workers::{WorkerEvent, import_file, load_roots, lower_priority, scan};
    use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
    use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RenameMode};
    use notify::{EventKind, RecursiveMode, Watcher};
    use od_core::TrackId;
    use od_library::Library;
    use std::collections::{HashMap, HashSet};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// A file whose writer closed it (or that was renamed into place) is
    /// imported once its size has not changed for this long.
    const STABLE: Duration = Duration::from_secs(2);
    /// A file only seen being created (no close yet) waits longer, in case
    /// the writer pauses.
    const STABLE_OPEN: Duration = Duration::from_secs(15);
    /// A deleted or moved-away path is looked at again after this long.
    const GONE_WAIT: Duration = Duration::from_secs(2);
    /// While files wait, they are looked at this often (never otherwise).
    const POLL: Duration = Duration::from_millis(500);
    /// A burst that keeps growing is imported in pieces this far apart.
    const BURST_MAX: Duration = Duration::from_secs(30);
    /// An empty file that stays empty this long is forgotten.
    const EMPTY_MAX: Duration = Duration::from_secs(120);
    /// While a stored folder is not watched, it is looked for this often.
    const ROOT_RETRY: Duration = Duration::from_secs(10);

    enum Msg {
        Event(notify::Result<notify::Event>),
        /// The stored folders changed: watch the new ones.
        Sync,
        Stop,
    }

    /// The running watcher's mailbox (none before start or after stop).
    static WATCHER: Mutex<Option<Sender<Msg>>> = Mutex::new(None);

    fn send(msg: Msg) {
        let guard = WATCHER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(msg);
        }
    }

    /// Starts the watcher thread (once, with the app). It watches every
    /// stored music folder; folders that cannot be watched are skipped with
    /// a warning.
    pub fn spawn_folder_watcher(
        library_path: PathBuf,
        events: Sender<WorkerEvent>,
        wake_analysis: Sender<()>,
    ) {
        let (tx, rx) = unbounded::<Msg>();
        {
            let mut guard = WATCHER.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return;
            }
            *guard = Some(tx.clone());
        }
        let spawned = std::thread::Builder::new()
            .name("od-watch".into())
            .spawn(move || {
                // First, so that the watcher's own inotify thread (created
                // below) inherits the idle priority too.
                lower_priority();
                let Ok(lib) = Library::open(&library_path) else {
                    return;
                };
                let handler_tx = tx.clone();
                let watcher = notify::recommended_watcher(
                    move |res: notify::Result<notify::Event>| {
                        let _ = handler_tx.send(Msg::Event(res));
                    },
                );
                let watcher = match watcher {
                    Ok(w) => w,
                    Err(e) => {
                        tracing::warn!(error = %e, "folder watch: cannot start (inotify limit?); new files are found at the next start");
                        return;
                    }
                };
                drop(tx);
                let mut w = Watch {
                    lib,
                    watcher,
                    roots: Vec::new(),
                    watched: HashMap::new(),
                    parents: Vec::new(),
                    pending: HashMap::new(),
                    ready_since: None,
                    gone: HashMap::new(),
                    moved_out: Vec::new(),
                    last_tick: Instant::now(),
                    events,
                    wake_analysis,
                };
                w.sync_roots();
                w.run(rx);
            });
        if spawned.is_err() {
            *WATCHER.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// The stored folders changed (one was added): watch the new ones.
    pub fn sync_roots() {
        send(Msg::Sync);
    }

    /// Asks the thread to stop; it drops the watcher and ends. Does not
    /// wait, so closing the app is never held up.
    pub fn stop_folder_watcher() {
        let tx = WATCHER.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(tx) = tx {
            let _ = tx.send(Msg::Stop);
        }
    }

    /// A new audio file that is not yet known to be complete.
    struct Candidate {
        size: u64,
        /// Since when the size has not changed.
        since: Instant,
        /// Closed after writing, or renamed into place.
        closed: bool,
    }

    /// The stored folder that holds `path` (the longest one).
    fn root_of<'a>(roots: &'a [PathBuf], path: &Path) -> Option<&'a PathBuf> {
        roots
            .iter()
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.as_os_str().len())
    }

    /// Whether `path` or anything below it is in the library.
    fn known_at(known: &HashSet<String>, path: &Path) -> bool {
        let p = path.to_string_lossy();
        let below = format!("{}/", p.trim_end_matches('/'));
        known.iter().any(|k| *k == *p || k.starts_with(&below))
    }

    struct Watch {
        lib: Library,
        watcher: notify::RecommendedWatcher,
        /// The stored music folders.
        roots: Vec<PathBuf>,
        /// The ones the kernel is watching, with the device (st_dev) of
        /// each: a different device or none means it was unmounted.
        watched: HashMap<PathBuf, u64>,
        /// Folders above missing roots, watched for the root coming back.
        parents: Vec<PathBuf>,
        pending: HashMap<PathBuf, Candidate>,
        /// Since when some candidate has been ready to import.
        ready_since: Option<Instant>,
        /// Paths deleted or moved away, with the time of the event.
        gone: HashMap<PathBuf, Instant>,
        /// Rename "from" events with their cookie, to tell a move out of
        /// the folders from a rename inside them.
        moved_out: Vec<(PathBuf, Option<usize>)>,
        last_tick: Instant,
        events: Sender<WorkerEvent>,
        wake_analysis: Sender<()>,
    }

    impl Watch {
        /// Whether some stored folder is not watched right now.
        fn some_unwatched(&self) -> bool {
            self.roots.iter().any(|r| !self.watched.contains_key(r))
        }

        /// Event loop. Blocks without a timeout while no file is waiting
        /// and every stored folder is watched, so an idle library costs no
        /// CPU.
        fn run(&mut self, rx: Receiver<Msg>) {
            loop {
                let waiting =
                    !self.pending.is_empty() || !self.gone.is_empty() || !self.moved_out.is_empty();
                let timeout = if waiting {
                    Some(POLL)
                } else if self.some_unwatched() {
                    Some(ROOT_RETRY)
                } else {
                    None
                };
                let msg = match timeout {
                    None => match rx.recv() {
                        Ok(m) => Some(m),
                        Err(_) => break,
                    },
                    Some(t) => match rx.recv_timeout(t) {
                        Ok(m) => Some(m),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                };
                let timed_out = msg.is_none();
                // The events already queued belong to the same batch: a
                // rename's "both" follows its "from" there.
                let batch_end = rx.is_empty();
                match msg {
                    Some(Msg::Stop) => break,
                    Some(Msg::Sync) => {
                        let back = self.sync_roots();
                        if !back.is_empty() {
                            self.catch_up(&back);
                        }
                    }
                    Some(Msg::Event(Ok(ev))) => self.on_event(ev),
                    Some(Msg::Event(Err(e))) => {
                        tracing::warn!(error = %e, "folder watch: error from the watcher");
                    }
                    None => {}
                }
                self.check_mounts();
                if batch_end {
                    self.flush_moved_out();
                }
                if timed_out && self.some_unwatched() {
                    self.retry_roots();
                }
                let due = self.last_tick.elapsed() >= POLL;
                if due && !self.pending.is_empty() {
                    self.tick();
                }
                if due && !self.gone.is_empty() {
                    self.tick_gone();
                }
            }
            // Dropping the watcher closes its inotify descriptor.
            tracing::debug!("folder watch: stopped");
        }

        /// Watched roots that were unmounted, deleted or replaced (gone, or
        /// on another device than when they were watched) stop being
        /// watched, and nothing waiting to be removed below them is removed.
        fn check_mounts(&mut self) {
            let lost: Vec<PathBuf> = self
                .watched
                .iter()
                .filter(|(root, dev)| std::fs::metadata(root).map(|m| m.dev()).ok() != Some(**dev))
                .map(|(root, _)| root.clone())
                .collect();
            for root in &lost {
                tracing::info!(root = %root.display(), "folder watch: folder gone (disk disconnected?), no longer watched");
                let _ = self.watcher.unwatch(root);
                self.watched.remove(root);
                self.drop_gone_under(root);
            }
            if !lost.is_empty() {
                self.watch_parents();
            }
        }

        /// Forgets the paths waiting to be removed at or below `root`.
        fn drop_gone_under(&mut self, root: &Path) {
            self.gone.retain(|p, _| !p.starts_with(root));
            self.moved_out.retain(|(p, _)| !p.starts_with(root));
        }

        /// Looks for stored folders that are not watched: watches the ones
        /// that are back and catches up with the files added meanwhile.
        fn retry_roots(&mut self) {
            let missing: Vec<PathBuf> = self
                .roots
                .iter()
                .filter(|r| !self.watched.contains_key(*r))
                .cloned()
                .collect();
            if missing.iter().any(|r| r.is_dir()) {
                let back = self.sync_roots();
                if !back.is_empty() {
                    self.catch_up(&back);
                }
            }
        }

        /// Watches the stored folders that are not watched yet, and watches
        /// a folder above each missing one for its return. Returns the
        /// folders that were newly watched although they were stored before
        /// (a disk connected again). A folder that is missing (a disk not
        /// connected) or cannot be watched (the inotify limit) is logged; a
        /// missing one is tried again later.
        fn sync_roots(&mut self) -> Vec<PathBuf> {
            let roots = load_roots(&self.lib);
            let old_roots = self.roots.clone();
            // Watches inside a folder that now covers them are dropped.
            let covered: Vec<PathBuf> = self
                .watched
                .keys()
                .filter(|w| roots.iter().any(|r| r != *w && w.starts_with(r)))
                .cloned()
                .collect();
            for old in covered {
                let _ = self.watcher.unwatch(&old);
                self.watched.remove(&old);
            }
            let mut back = Vec::new();
            for root in &roots {
                if self.watched.contains_key(root) {
                    continue;
                }
                let dev = match std::fs::metadata(root) {
                    Ok(m) if m.is_dir() => m.dev(),
                    _ => {
                        tracing::info!(root = %root.display(), "folder watch: folder not available (disk not connected?), not watched for now");
                        continue;
                    }
                };
                match self.watcher.watch(root, RecursiveMode::Recursive) {
                    Ok(()) => {
                        tracing::info!(root = %root.display(), "folder watch: watching");
                        self.watched.insert(root.clone(), dev);
                        if old_roots.contains(root) {
                            back.push(root.clone());
                        }
                    }
                    Err(e) => {
                        tracing::warn!(root = %root.display(), error = %e, "folder watch: cannot watch this folder (inotify limit? see fs.inotify.max_user_watches)");
                    }
                }
            }
            self.roots = roots;
            self.watch_parents();
            back
        }

        /// Keeps a (non-recursive) watch on the nearest existing folder
        /// above each stored folder that is not watched, so that its return
        /// is noticed; drops those watches once every folder is watched.
        fn watch_parents(&mut self) {
            let mut want: Vec<PathBuf> = Vec::new();
            for root in &self.roots {
                if self.watched.contains_key(root) {
                    continue;
                }
                let mut p = root.parent();
                while let Some(dir) = p {
                    if dir.is_dir() {
                        if !want.iter().any(|w| w == dir) {
                            want.push(dir.to_path_buf());
                        }
                        break;
                    }
                    p = dir.parent();
                }
            }
            let drop: Vec<PathBuf> = self
                .parents
                .iter()
                .filter(|p| !want.contains(p))
                .cloned()
                .collect();
            for p in drop {
                let _ = self.watcher.unwatch(&p);
                self.parents.retain(|w| *w != p);
            }
            for p in want {
                if !self.parents.contains(&p)
                    && self.watcher.watch(&p, RecursiveMode::NonRecursive).is_ok()
                {
                    self.parents.push(p);
                }
            }
        }

        /// The same as the start-up scan for `roots`: imports the audio
        /// files there that are not in the library, with one notice.
        fn catch_up(&mut self, roots: &[PathBuf]) {
            let known = match self.lib.track_paths() {
                Ok(k) => k,
                Err(e) => {
                    tracing::warn!(error = %e, "folder watch: cannot read the library");
                    return;
                }
            };
            let (mut added, mut failed) = (0usize, 0usize);
            for root in roots {
                for path in scan(root) {
                    if known.contains(&*path.to_string_lossy()) {
                        continue;
                    }
                    match import_file(&mut self.lib, &path) {
                        Ok(_) => added += 1,
                        Err(e) => {
                            if self.lib.track_by_path(&path).ok().flatten().is_none() {
                                failed += 1;
                                tracing::warn!(path = %path.display(), error = %e, "folder watch: import failed");
                            }
                        }
                    }
                }
            }
            tracing::info!(
                added,
                failed,
                "folder watch: caught up with a folder that came back"
            );
            if added > 0 {
                let _ = self
                    .events
                    .send(WorkerEvent::ImportFinished { added, failed });
                let _ = self.wake_analysis.send(());
            }
        }

        /// Whether `path` lies in a folder watched above a missing root.
        fn in_parent(&self, path: &Path) -> bool {
            path.parent()
                .is_some_and(|p| self.parents.iter().any(|w| w == p))
                || self.parents.iter().any(|w| w == path)
        }

        /// An audio file inside a stored folder, not below a hidden name.
        fn wanted(&self, path: &Path) -> bool {
            od_core::AudioFormat::is_supported_extension(path)
                && self.roots.iter().any(|r| {
                    path.strip_prefix(r).is_ok_and(|rel| {
                        !rel.components()
                            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
                    })
                })
        }

        /// Whether `path` is a stored folder itself or holds one.
        fn is_root_or_above(&self, path: &Path) -> bool {
            self.roots.iter().any(|r| r.starts_with(path))
        }

        fn on_event(&mut self, ev: notify::Event) {
            if ev.paths.iter().any(|p| self.in_parent(p)) {
                // Something changed above a missing folder: is it back?
                self.retry_roots();
                if ev
                    .paths
                    .iter()
                    .all(|p| self.in_parent(p) && !self.roots.contains(p))
                {
                    return;
                }
            }
            if ev.need_rescan() {
                // The kernel queue overflowed: events were lost, so look
                // at the folders again.
                tracing::warn!("folder watch: events were lost; scanning the folders");
                for root in self.roots.clone() {
                    self.queue_dir(&root);
                }
                self.retry_roots();
            }
            // A stored folder itself deleted, moved or unmounted: never a
            // reason to remove tracks.
            if ev.paths.iter().any(|p| self.is_root_or_above(p))
                && matches!(
                    ev.kind,
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                )
            {
                let hit: Vec<_> = ev
                    .paths
                    .iter()
                    .filter(|p| self.is_root_or_above(p))
                    .cloned()
                    .collect();
                for p in &hit {
                    tracing::info!(path = %p.display(), "folder watch: a music folder itself changed; nothing removed");
                    self.drop_gone_under(p);
                }
                self.check_mounts();
                return;
            }
            match ev.kind {
                EventKind::Create(CreateKind::Folder) => {
                    for p in &ev.paths {
                        self.queue_dir(p);
                    }
                }
                EventKind::Create(_) => {
                    for p in &ev.paths {
                        if p.is_dir() {
                            self.queue_dir(p);
                        } else {
                            self.queue_file(p, false);
                        }
                    }
                }
                EventKind::Access(AccessKind::Close(AccessMode::Write)) => {
                    for p in &ev.paths {
                        self.queue_file(p, true);
                    }
                }
                // inotify sends From, To and then Both for a move inside
                // the watched folders: only Both is acted on as a rename.
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
                    self.settle_moved_out(ev.tracker());
                    if let [old, new] = ev.paths.as_slice() {
                        self.renamed(old, new);
                    }
                }
                // Moved in from outside (or under a temporary name).
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                    self.settle_moved_out(ev.tracker());
                    for p in &ev.paths {
                        self.arrived(p);
                    }
                }
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                    for p in &ev.paths {
                        tracing::debug!(path = %p.display(), "folder watch: moved away");
                        self.moved_out.push((p.clone(), ev.tracker()));
                    }
                }
                EventKind::Remove(_) => {
                    for p in &ev.paths {
                        tracing::debug!(path = %p.display(), "folder watch: deleted");
                        self.mark_gone(p);
                    }
                }
                _ => {}
            }
        }

        /// A "from" whose "both" (same cookie) follows is a rename inside
        /// the folders.
        fn settle_moved_out(&mut self, tracker: Option<usize>) {
            if let Some(t) = tracker {
                self.moved_out.retain(|(_, c)| *c != Some(t));
            } else {
                // A "both" without a cookie: the rename before it is paired.
                self.moved_out.pop();
            }
        }

        /// At the end of a batch of events: "from" events without their
        /// "both" are moves out of the watched folders.
        fn flush_moved_out(&mut self) {
            for (p, _) in std::mem::take(&mut self.moved_out) {
                self.mark_gone(&p);
            }
        }

        /// A path below a stored folder was deleted or moved out: its
        /// tracks are removed after a wait, if it is still gone.
        fn mark_gone(&mut self, path: &Path) {
            if self.is_root_or_above(path) || root_of(&self.roots, path).is_none() {
                return;
            }
            self.gone
                .entry(path.to_path_buf())
                .or_insert_with(Instant::now);
        }

        /// A file or folder that came into place from elsewhere.
        fn arrived(&mut self, path: &Path) {
            if path.is_dir() {
                self.queue_dir(path);
            } else {
                self.queue_file(path, true);
            }
        }

        /// A file or folder was renamed or moved inside the watched
        /// folders. Tracks that were at the old place follow it (keeping
        /// id, analysis, cues, playlists); otherwise it is something new.
        fn renamed(&mut self, old: &Path, new: &Path) {
            self.gone.retain(|p, _| !(p == old || p.starts_with(old)));
            if !new.is_dir() && !self.wanted(new) {
                tracing::debug!(from = %old.display(), to = %new.display(), "folder watch: renamed to something that is not audio here");
                return;
            }
            match self.lib.rename_track_path(old, new) {
                Ok(ids) if !ids.is_empty() => {
                    tracing::info!(tracks = ids.len(), from = %old.display(), to = %new.display(), "folder watch: tracks follow their moved files");
                }
                // Not a known track: a download that dropped its temporary
                // name, or a folder with new files.
                Ok(_) => self.arrived(new),
                Err(e) => {
                    tracing::warn!(from = %old.display(), error = %e, "folder watch: cannot update the moved path");
                }
            }
        }

        /// Every audio file below a folder that is not in the library yet
        /// (the watch of a new folder starts after its first files exist).
        fn queue_dir(&mut self, dir: &Path) {
            if !dir.is_dir() {
                return;
            }
            for p in scan(dir) {
                self.queue_file(&p, true);
            }
        }

        /// Notes a file that may need importing; it is imported once its
        /// size is stable (see [Self::tick]).
        fn queue_file(&mut self, path: &Path, closed: bool) {
            if !self.wanted(path) || self.lib.track_by_path(path).ok().flatten().is_some() {
                return;
            }
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let now = Instant::now();
            let c = self.pending.entry(path.to_path_buf()).or_insert(Candidate {
                size,
                since: now,
                closed,
            });
            c.closed |= closed;
            if closed {
                // A close or a rename is activity: wait the full time again.
                c.since = now;
                c.size = size;
            }
        }

        /// Looks at the waiting files: forgets those that are gone, and
        /// imports the stable ones in one batch. While other files of the
        /// same burst are still being written the batch waits, so that
        /// copying 50 files gives one "Added 50 tracks".
        fn tick(&mut self) {
            let now = Instant::now();
            self.last_tick = now;
            let mut ready: Vec<PathBuf> = Vec::new();
            let mut gone: Vec<PathBuf> = Vec::new();
            let mut unsettled = false;
            for (p, c) in self.pending.iter_mut() {
                let Ok(meta) = std::fs::metadata(p) else {
                    gone.push(p.clone());
                    continue;
                };
                if !meta.is_file() {
                    gone.push(p.clone());
                    continue;
                }
                if meta.len() != c.size {
                    c.size = meta.len();
                    c.since = now;
                }
                let idle = now.duration_since(c.since);
                let need = if c.closed { STABLE } else { STABLE_OPEN };
                if c.size > 0 && idle >= need {
                    ready.push(p.clone());
                } else if c.size == 0 && idle >= EMPTY_MAX {
                    gone.push(p.clone());
                } else {
                    unsettled = true;
                }
            }
            for p in gone {
                self.pending.remove(&p);
            }
            if ready.is_empty() {
                self.ready_since = None;
                return;
            }
            let since = *self.ready_since.get_or_insert(now);
            if unsettled && now.duration_since(since) < BURST_MAX {
                return;
            }
            self.import(ready);
        }

        /// Checks the paths deleted or moved away at least `GONE_WAIT` ago
        /// and removes their tracks if they are still gone, in one batch.
        /// Nothing is removed when the file is back, when its stored folder
        /// is missing, not watched or on another device (a disk
        /// disconnected), or when the path cannot be checked.
        fn tick_gone(&mut self) {
            self.last_tick = Instant::now();
            let due: Vec<PathBuf> = self
                .gone
                .iter()
                .filter(|(_, t)| t.elapsed() >= GONE_WAIT)
                .map(|(p, _)| p.clone())
                .collect();
            if due.is_empty() {
                return;
            }
            let known = self.lib.track_paths().unwrap_or_default();
            let mut ids: Vec<TrackId> = Vec::new();
            for p in due {
                self.gone.remove(&p);
                let Some(root) = root_of(&self.roots, &p).cloned() else {
                    continue;
                };
                if p == root || self.is_root_or_above(&p) {
                    continue;
                }
                // The disk must still be the one that was watched.
                let Some(dev) = self.watched.get(&root).copied() else {
                    continue;
                };
                match std::fs::metadata(&root) {
                    Ok(m) if m.is_dir() && m.dev() == dev => {}
                    _ => {
                        tracing::info!(root = %root.display(), "folder watch: music folder not available; nothing removed");
                        continue;
                    }
                }
                match std::fs::symlink_metadata(&p) {
                    // Back again (deleted and recreated, or renamed back).
                    Ok(_) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        tracing::warn!(path = %p.display(), error = %e, "folder watch: cannot check a path; nothing removed");
                        continue;
                    }
                }
                if !known_at(&known, &p) {
                    continue;
                }
                let prefix = format!("{}/", p.to_string_lossy().trim_end_matches('/'));
                let text = p.to_string_lossy().into_owned();
                let found: Vec<TrackId> = self
                    .lib
                    .tracks_at_or_under(&text, &prefix)
                    .unwrap_or_default();
                // Only tracks whose own file is really gone (a folder
                // deleted and recreated may hold some files again).
                ids.extend(found.into_iter().filter(|id| {
                    self.lib.track(*id).is_ok_and(|t| {
                        matches!(
                            std::fs::symlink_metadata(&t.path),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound
                        )
                    })
                }));
            }
            ids.sort_by_key(|t| t.0);
            ids.dedup();
            let mut removed = 0usize;
            for id in ids {
                // The same removal as the app's own "remove from the
                // collection": cues, playlist entries and analysis go with it.
                match self.lib.remove_track(id) {
                    Ok(()) => removed += 1,
                    Err(e) => {
                        tracing::warn!(track = %id, error = %e, "folder watch: cannot remove a track");
                    }
                }
            }
            if removed > 0 {
                tracing::info!(removed, "folder watch: removed tracks whose files are gone");
                let _ = self.events.send(WorkerEvent::TracksRemoved { removed });
            }
        }

        fn import(&mut self, mut files: Vec<PathBuf>) {
            files.sort();
            self.ready_since = None;
            let (mut added, mut failed) = (0usize, 0usize);
            for p in files {
                self.pending.remove(&p);
                // Another importer (a finished download, the start-up scan)
                // may have added it already.
                if self.lib.track_by_path(&p).ok().flatten().is_some() {
                    continue;
                }
                match import_file(&mut self.lib, &p) {
                    Ok(_) => added += 1,
                    Err(e) => {
                        // Lost a race with another importer: not a failure.
                        if self.lib.track_by_path(&p).ok().flatten().is_none() {
                            failed += 1;
                            tracing::warn!(path = %p.display(), error = %e, "folder watch: import failed");
                        }
                    }
                }
            }
            tracing::info!(added, failed, "folder watch: imported new files");
            if added + failed > 0 {
                let _ = self
                    .events
                    .send(WorkerEvent::ImportFinished { added, failed });
                if added > 0 {
                    let _ = self.wake_analysis.send(());
                }
            }
        }
    }
}
