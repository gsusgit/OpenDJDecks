//! Explorer: browse folders on disk and play directly.
//!
//! The roots are the machine's: the home folder, the music folder (when it
//! exists), the file system root `/` and every mounted removable or external
//! volume (USB sticks, SD cards, external disks; small boot partitions such
//! as VTOYEFI are left out). The old user-chosen roots (`explorer.roots` in
//! the library meta) are no longer read.
//! Every root is a tree of its sub-folders, to any depth. Folders are listed
//! lazily: a folder's sub-folders are read when it is expanded (or selected),
//! and each listed sub-folder is probed once for whether it has sub-folders
//! of its own, so the expand mark only shows where there is something to
//! expand. Selecting a folder (a click; the controller's encoder leaves it
//! closed) expands it and lists its audio files in the track table at once
//! (file names, or library data for files already in the collection); with "include subfolders" (`explorer.recursive`, kept in
//! the library meta) the files of all its sub-folders are listed as well —
//! other players only list the folder itself. Tags are read in the background and
//! fill in as they arrive. Loading a file adds it to the collection through
//! the same import as ADD MUSIC, queues its analysis and then loads it to a
//! deck (Perform) or the preview player (Prepare). Files are never copied.

use crate::app::{App, handler};
use crate::browser::{self, SortFields};
use crate::models::model;
use crate::workers::import_file;
use crate::{ExplorerRow, TrackRow, decks, format, player};
use crossbeam_channel::{Receiver, Sender, unbounded};
use od_core::{MusicalKey, TrackId};
use od_library::Library;
use slint::SharedString;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const META_RECURSIVE: &str = "explorer.recursive";
/// Recursive listing stops at this folder depth below the opened folder.
pub(crate) const MAX_DEPTH: usize = 32;
/// Recursive listing stops after this many files (huge trees stay usable).
pub(crate) const MAX_FILES: usize = 20_000;

/// One audio file of the open folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ExplorerFile {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub bpm: Option<f64>,
    pub key: Option<MusicalKey>,
    pub duration: f64,
    /// The file is in the collection.
    pub track: Option<TrackId>,
    pub analysed: bool,
    /// Tags were read (or came from the library).
    pub tagged: bool,
    // What the library knows about the file once it is in the collection
    // (empty until then): the table paints these and the sort reads them,
    // so a folder behaves like ALL tracks instead of a list of names.
    pub album: String,
    pub genre: String,
    pub label: String,
    pub comment: String,
    pub rating: u8,
    pub color: Option<od_core::CueColor>,
    pub year: u16,
    /// Full timestamp: the sort keeps the time of day, the column shows the
    /// day only.
    pub date_added: String,
    pub plays: u32,
    pub bitrate: u32,
    pub missing: bool,
    /// Content hash, once the file is in the collection: the STEMS column
    /// asks the cache by it.
    pub hash: Option<od_core::ContentHash>,
}

impl ExplorerFile {
    /// A file not read yet: "Artist - Title" file names are split.
    pub fn from_name(path: PathBuf) -> Self {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (artist, title) = match stem.split_once(" - ") {
            Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => {
                (a.trim().to_string(), t.trim().to_string())
            }
            _ => (String::new(), stem),
        };
        Self {
            path,
            title,
            artist,
            analysed: true,
            ..Default::default()
        }
    }

    fn from_record(path: PathBuf, t: &od_library::TrackRecord) -> Self {
        Self {
            path,
            title: t.tags.title.clone(),
            artist: t.tags.artist.clone(),
            bpm: t.bpm,
            key: t.key,
            duration: t.duration,
            track: Some(t.id),
            analysed: t.analysis_version >= od_analysis::ANALYSIS_VERSION,
            tagged: true,
            album: t.tags.album.clone(),
            genre: t.tags.genre.clone(),
            label: t.tags.label.clone(),
            comment: t.tags.comment.clone(),
            rating: t.tags.rating,
            color: t.tags.color,
            year: t.tags.year.unwrap_or(0),
            date_added: t.date_added.clone(),
            plays: t.play_count,
            bitrate: t.bit_rate.unwrap_or(0),
            missing: t.missing,
            hash: Some(t.content_hash.clone()),
        }
    }
}

impl SortFields for ExplorerFile {
    fn title(&self) -> &str {
        &self.title
    }
    fn artist(&self) -> &str {
        &self.artist
    }
    fn album(&self) -> &str {
        &self.album
    }
    fn genre(&self) -> &str {
        &self.genre
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn comment(&self) -> &str {
        &self.comment
    }
    fn bpm(&self) -> Option<f64> {
        self.bpm
    }
    fn key(&self) -> Option<MusicalKey> {
        self.key
    }
    fn rating(&self) -> u8 {
        self.rating
    }
    fn duration(&self) -> f64 {
        self.duration
    }
    fn colour(&self) -> u8 {
        browser::colour_index(self.color)
    }
    fn year(&self) -> u16 {
        self.year
    }
    fn play_count(&self) -> u32 {
        self.plays
    }
    fn bitrate(&self) -> u32 {
        self.bitrate
    }
    fn date_added(&self) -> &str {
        &self.date_added
    }
}

#[derive(Default)]
pub(crate) struct ExplorerState {
    pub roots: Vec<PathBuf>,
    /// Display names of the roots that are not their folder name (Home, `/`).
    root_names: HashMap<PathBuf, String>,
    pub expanded: HashSet<PathBuf>,
    /// Sub-folders of listed folders.
    children: HashMap<PathBuf, Vec<PathBuf>>,
    /// Whether a not yet listed folder has sub-folders (probed once).
    has_subdirs: HashMap<PathBuf, bool>,
    /// List the files of sub-folders too ("include subfolders").
    pub recursive: bool,
    /// Folder paths of the sidebar rows, by row id.
    visible: Vec<PathBuf>,
    /// The folder shown in the track list, if any.
    pub open: Option<PathBuf>,
    pub files: Vec<ExplorerFile>,
    /// Files of the open folder that the search box hides (they come back
    /// when the search changes); see [`ExplorerState::filter`].
    pub hidden: Vec<ExplorerFile>,
    /// Bumped whenever another folder opens; stale tag results are dropped.
    generation: u64,
}

/// The home folder: the user's, or in tests the fixture's stand-in.
fn home_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(h) = test_home::get() {
        return Some(h);
    }
    std::env::home_dir()
}

/// Tests run in parallel in one process, so each test thread can point the
/// home root at its own fixture folder.
#[cfg(test)]
pub(crate) mod test_home {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static HOME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    pub(crate) fn set(home: PathBuf) {
        HOME.with(|h| *h.borrow_mut() = Some(home));
    }

    pub(super) fn get() -> Option<PathBuf> {
        HOME.with(|h| h.borrow().clone())
    }
}

/// Volumes smaller than this are boot partitions (VTOYEFI and the like).
const SMALL_VOLUME: u64 = 256 * 1024 * 1024;

/// A mounted volume the tree leaves out: a small boot partition, or one
/// named like one (VTOYEFI, EFI, ESP).
pub(crate) fn boot_volume(name: &str, total_bytes: u64) -> bool {
    let upper = name.to_ascii_uppercase();
    (total_bytes > 0 && total_bytes < SMALL_VOLUME)
        || upper == "VTOYEFI"
        || upper == "EFI"
        || upper == "ESP"
        || upper.ends_with("EFI")
}

/// The roots of the machine tree, in order: Home, Music (when it exists),
/// `/`, then the mounted volumes by name, without the boot partitions and
/// without a volume already listed.
pub(crate) fn machine_roots(
    home: Option<PathBuf>,
    volumes: Vec<od_devices::Volume>,
) -> (Vec<PathBuf>, HashMap<PathBuf, String>) {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut names = HashMap::new();
    if let Some(home) = home.filter(|h| h.is_dir()) {
        let music = home.join("Music");
        roots.push(home.clone());
        names.insert(home, od_i18n::tr("Home").to_string());
        if music.is_dir() {
            roots.push(music);
        }
    }
    names.insert(PathBuf::from("/"), "/".to_string());
    roots.push(PathBuf::from("/"));
    let mut volumes = volumes;
    volumes.sort_by_key(|v| v.name.to_lowercase());
    for v in volumes {
        if boot_volume(&v.name, v.total_bytes) || roots.contains(&v.mount_point) {
            continue;
        }
        names.insert(v.mount_point.clone(), v.name.clone());
        roots.push(v.mount_point);
    }
    (roots, names)
}

/// Folders the Explorer does not show: hidden ones.
pub(crate) fn hidden_dir(name: &str) -> bool {
    name.starts_with('.')
}

fn name_key(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Kernel folders the tree does not show.
fn system_dir(p: &Path) -> bool {
    p == Path::new("/proc") || p == Path::new("/sys")
}

/// Whether the folder `child`, listed inside `dir`, is a link (or leads)
/// back to `dir` or one of its parents: following it would loop.
fn loops_back(dir: &Path, child: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(child) else {
        return false;
    };
    let here = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    here.starts_with(&real)
}

/// Sub-folders and supported audio files of `dir`, each sorted by name.
/// Hidden folders, `/proc`, `/sys` and links back to `dir` or a parent are
/// left out. A folder that cannot be read (no permission) lists nothing.
pub(crate) fn list_dir(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    if let Ok(read) = std::fs::read_dir(dir) {
        for e in read.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            // Follow symlinks for the type (music folders are often linked).
            let Ok(meta) = std::fs::metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                if !hidden_dir(&name) && !system_dir(&p) && !loops_back(dir, &p) {
                    dirs.push(p);
                }
            } else if meta.is_file()
                && !name.starts_with('.')
                && od_core::AudioFormat::is_supported_extension(&p)
            {
                files.push(p);
            }
        }
    }
    dirs.sort_by_key(|p| name_key(p));
    files.sort_by_key(|p| name_key(p));
    (dirs, files)
}

/// Whether `dir` has at least one sub-folder the Explorer shows.
pub(crate) fn has_subdirs(dir: &Path) -> bool {
    !list_dir(dir).0.is_empty()
}

/// Audio files of `dir`. With `recursive`, the files of all sub-folders
/// follow the folder's own files, depth first, each folder sorted by name
/// (hidden and player data folders skipped, symlink loops followed once, at
/// most [`MAX_DEPTH`] levels and [`MAX_FILES`] files).
pub(crate) fn list_files(dir: &Path, recursive: bool) -> Vec<PathBuf> {
    if !recursive {
        return list_dir(dir).1;
    }
    fn walk(dir: &Path, depth: usize, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
        if out.len() >= MAX_FILES {
            return;
        }
        let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if !seen.insert(real) {
            return;
        }
        let (dirs, files) = list_dir(dir);
        let room = MAX_FILES - out.len();
        out.extend(files.into_iter().take(room));
        if depth < MAX_DEPTH {
            for d in dirs {
                walk(&d, depth + 1, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut HashSet::new(), &mut out);
    out
}

impl ExplorerState {
    pub fn load(lib: &Library) -> Self {
        let recursive = lib
            .meta(META_RECURSIVE)
            .ok()
            .flatten()
            .is_some_and(|v| v == "1");
        let (roots, root_names) = machine_roots(home_dir(), od_devices::volumes::list());
        Self {
            roots,
            root_names,
            recursive,
            ..Default::default()
        }
    }

    pub fn close(&mut self) {
        self.open = None;
        self.files.clear();
        self.hidden.clear();
        self.generation += 1;
    }

    /// Applies the search box to the open folder: `files` keeps the files
    /// that match (the same matching as the lists, over title, artist, album,
    /// genre, label, comment and file name), the others wait in `hidden`.
    /// The selection stays on the same files; the caller sorts afterwards.
    /// Without a search and without hidden files there is nothing to do.
    pub fn filter(&mut self, query: &str, selection: &mut BTreeSet<usize>) {
        use crate::browser::fuzzy::{Folded, Query, score_folded};
        let q = Query::new(query);
        if q.is_empty() && self.hidden.is_empty() {
            return;
        }
        let selected: HashSet<PathBuf> = selection
            .iter()
            .filter_map(|&i| self.files.get(i))
            .map(|f| f.path.clone())
            .collect();
        let mut all = std::mem::take(&mut self.files);
        all.append(&mut self.hidden);
        for f in all {
            let shown = q.is_empty() || {
                let name = f
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let rest = format!("{} {} {} {}", f.genre, f.label, f.comment, name);
                score_folded(&q, &Folded::of_parts(&f.title, &f.artist, &f.album, &rest)).is_some()
            };
            if shown {
                self.files.push(f);
            } else {
                self.hidden.push(f);
            }
        }
        *selection = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| selected.contains(&f.path))
            .map(|(i, _)| i)
            .collect();
    }

    pub fn track_at(&self, i: usize) -> Option<TrackId> {
        self.files.get(i).and_then(|f| f.track)
    }

    pub fn selected_ids(&self, selection: &BTreeSet<usize>) -> Vec<TrackId> {
        selection.iter().filter_map(|&i| self.track_at(i)).collect()
    }

    /// Sorts the files, keeping the selection on the same files. No column
    /// keeps the folder's name order.
    pub fn sort(
        &mut self,
        column: &str,
        descending: bool,
        selection: &mut BTreeSet<usize>,
        key_order: browser::KeyOrder,
    ) {
        let selected: HashSet<PathBuf> = selection
            .iter()
            .filter_map(|&i| self.files.get(i))
            .map(|f| f.path.clone())
            .collect();
        if browser::sort_key_known(column) {
            browser::sort_rows(&mut self.files, column, descending, &[], key_order);
        } else {
            self.files.sort_by_key(|f| name_key(&f.path));
        }
        *selection = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| selected.contains(&f.path))
            .map(|(i, _)| i)
            .collect();
    }

    /// Sub-folders of `dir`, listed on first use. Each sub-folder is probed
    /// for sub-folders of its own (one level, not listed).
    fn children_of(&mut self, dir: &Path) -> &[PathBuf] {
        if !self.children.contains_key(dir) {
            let (dirs, _) = list_dir(dir);
            for d in &dirs {
                self.has_subdirs.insert(d.clone(), has_subdirs(d));
            }
            self.children.insert(dir.to_path_buf(), dirs);
        }
        &self.children[dir]
    }

    /// Whether `dir` gets an expand mark.
    fn expandable(&mut self, dir: &Path) -> bool {
        if let Some(c) = self.children.get(dir) {
            return !c.is_empty();
        }
        *self
            .has_subdirs
            .entry(dir.to_path_buf())
            .or_insert_with(|| has_subdirs(dir))
    }

    /// Expands or collapses `dir`. Expanding re-lists it (folders change on
    /// disk).
    pub fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expand(dir);
        }
    }

    /// Expands `dir`, re-reading its sub-folders.
    pub fn expand(&mut self, dir: &Path) {
        self.children.remove(dir);
        self.has_subdirs.remove(dir);
        self.expanded.insert(dir.to_path_buf());
    }

    /// Sidebar rows for the roots and expanded folders.
    fn rows(&mut self) -> Vec<ExplorerRow> {
        let mut out = Vec::new();
        let mut paths = Vec::new();
        fn walk(
            st: &mut ExplorerState,
            dir: &Path,
            depth: i32,
            root: bool,
            out: &mut Vec<ExplorerRow>,
            paths: &mut Vec<PathBuf>,
        ) {
            let expanded = st.expanded.contains(dir);
            let has_children = st.expandable(dir);
            let name = match st.root_names.get(dir).filter(|_| root) {
                Some(n) => n.clone(),
                None => dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| dir.display().to_string()),
            };
            out.push(ExplorerRow {
                id: paths.len() as i32,
                name: name.into(),
                path: dir.display().to_string().into(),
                depth,
                root,
                has_children,
                expanded,
            });
            paths.push(dir.to_path_buf());
            if expanded {
                let kids = st.children_of(dir).to_vec();
                if let Some(r) = out.last_mut() {
                    r.has_children = !kids.is_empty();
                    r.expanded = !kids.is_empty();
                }
                for k in kids {
                    walk(st, &k, depth + 1, false, out, paths);
                }
            }
        }
        for r in self.roots.clone() {
            walk(self, &r, 0, true, &mut out, &mut paths);
        }
        self.visible = paths;
        out
    }

    pub(crate) fn path_of(&self, row: i32) -> Option<PathBuf> {
        usize::try_from(row)
            .ok()
            .and_then(|i| self.visible.get(i))
            .cloned()
    }
}

// ── Background work ─────────────────────────────────────────────────────

/// Tags of a file read in the background.
struct TagResult {
    generation: u64,
    path: PathBuf,
    title: String,
    artist: String,
    bpm: Option<f64>,
    duration: f64,
}

/// What to do once a file is in the collection.
#[derive(Clone, Copy, Debug)]
enum LoadTarget {
    /// A deck (0-based).
    Deck(usize),
    /// Double-click / browse press: free deck (Perform) or preview (Prepare).
    Free,
    /// A Prepare player (1 = the main player, 2 = the second player).
    Player(u8),
    /// Only add it to the collection (row menu Import).
    Collection,
}

struct Imported {
    path: PathBuf,
    result: Result<TrackId, String>,
    target: LoadTarget,
}

pub(crate) struct ExplorerRuntime {
    tags_tx: Sender<TagResult>,
    tags_rx: Receiver<TagResult>,
    import_tx: Sender<Imported>,
    import_rx: Receiver<Imported>,
    /// Files being added, so a second click does not add twice.
    importing: std::cell::RefCell<HashSet<PathBuf>>,
}

impl Default for ExplorerRuntime {
    fn default() -> Self {
        let (tags_tx, tags_rx) = unbounded();
        let (import_tx, import_rx) = unbounded();
        Self {
            tags_tx,
            tags_rx,
            import_tx,
            import_rx,
            importing: Default::default(),
        }
    }
}

/// BPM from the file's tags (TBPM and equivalents), if any.
fn tagged_bpm(path: &Path) -> Option<f64> {
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::{MetadataOptions, StandardTagKey};
    use symphonia::core::probe::Hint;
    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let find = |rev: &symphonia::core::meta::MetadataRevision| {
        rev.tags()
            .iter()
            .find(|t| t.std_key == Some(StandardTagKey::Bpm))
            .and_then(|t| parse_bpm(&t.value.to_string()))
    };
    let early = probed
        .metadata
        .get()
        .and_then(|m| m.current().and_then(find));
    early.or_else(|| probed.format.metadata().current().and_then(find))
}

/// "128", "127.5", "128 BPM" → BPM within a plausible range.
pub(crate) fn parse_bpm(s: &str) -> Option<f64> {
    let num: String = s
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    num.replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|b| (20.0..=400.0).contains(b))
}

/// Reads tags of untagged files of the open folder (one thread per folder).
fn read_tags_in_background(app: &App, generation: u64, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let tx = app.explorer.tags_tx.clone();
    std::thread::Builder::new()
        .name("od-explorer-tags".into())
        .spawn(move || {
            for path in paths {
                let Ok(info) = od_decode::probe(&path) else {
                    continue;
                };
                let r = TagResult {
                    generation,
                    bpm: tagged_bpm(&path),
                    title: info.tags.title,
                    artist: info.tags.artist,
                    duration: info.duration.unwrap_or(0.0),
                    path,
                };
                if tx.send(r).is_err() {
                    return;
                }
            }
        })
        .ok();
}

// ── Projection ──────────────────────────────────────────────────────────

pub(crate) fn refresh_tree(app: &App) {
    let (rows, selected) = {
        let mut st = app.state.borrow_mut();
        let rows = st.explorer.rows();
        let selected = st
            .explorer
            .open
            .as_ref()
            .and_then(|o| st.explorer.visible.iter().position(|p| p == o))
            .map(|i| i as i32)
            .unwrap_or(-1);
        (rows, selected)
    };
    app.ui.set_explorer(model(rows));
    app.ui.set_explorer_selected(selected);
}

/// Table rows of the open folder; `images` gives the (preview, artwork) of a
/// file already in the collection.
pub(crate) fn file_rows(
    files: &[ExplorerFile],
    selection: &BTreeSet<usize>,
    current_key: Option<MusicalKey>,
    notation: od_core::KeyNotation,
    loaded: &[(TrackId, usize)],
    images: impl Fn(TrackId) -> (slint::Image, slint::Image),
) -> Vec<TrackRow> {
    files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (preview, artwork) = f.track.map(&images).unwrap_or_default();
            // What the library knows about the file (empty until it is
            // in the collection): the row already carries it — no query per
            // file and per refresh.
            crate::browser::TrackRowView {
                preview,
                artwork,
                id: f.track.map(|t| t.0 as i32).unwrap_or(-1 - i as i32),
                position: i as i32 + 1,
                key: f.key.map(|k| k.format(notation)).unwrap_or_default().into(),
                key_distance: browser::key_distance(current_key, f.key),
                selected: selection.contains(&i),
                deck: f
                    .track
                    .and_then(|t| loaded.iter().find(|(id, _)| *id == t))
                    .map(|(_, d)| *d as i32 + 1)
                    .unwrap_or(0),
            }
            .explorer(f)
        })
        .collect()
}

/// The open folder in the track table and list header.
pub(crate) fn refresh_files(app: &App) {
    let ids: Vec<TrackId> = app
        .state
        .borrow()
        .explorer
        .files
        .iter()
        .filter_map(|f| f.track)
        .collect();
    browser::list_images(app, &ids);
    let st = app.state.borrow();
    let Some(folder) = st.explorer.open.as_ref() else {
        return;
    };
    let ex = &st.explorer;
    let sel = &st.browser.selection;
    let current_key = st
        .player
        .current
        .and_then(|id| ex.files.iter().find(|f| f.track == Some(id)))
        .and_then(|f| f.key);
    let loaded = {
        let d = app.decks.borrow();
        if d.source_is_stick() {
            Vec::new()
        } else {
            d.loaded_decks()
        }
    };
    let ro = st.read_only();
    let images = |id: TrackId| {
        let b = &st.browser;
        (
            b.previews.get(&(ro, id)).cloned().unwrap_or_default(),
            b.artworks
                .get(&(ro, id))
                .cloned()
                .flatten()
                .unwrap_or_default(),
        )
    };
    let mut rows = file_rows(
        &ex.files,
        sel,
        current_key,
        st.settings.key_notation(),
        &loaded,
        images,
    );
    if !ro {
        let rec = app.recorder.borrow();
        for r in rows.iter_mut().filter(|r| r.id >= 0) {
            r.played = rec.played.contains(&TrackId(r.id as _));
        }
    }
    // STEMS in a folder: the same cache and the same batch the lists show.
    // Only a file that is already in the collection can have them.
    if !ro && browser::stems_shown(&st) {
        let decks = app.decks.borrow();
        let cache = decks.stem_cache();
        for (row, f) in rows.iter_mut().zip(ex.files.iter()) {
            let (Some(id), Some(hash)) = (f.track, f.hash.as_ref()) else {
                continue;
            };
            let cached = crate::stems_batch::cached(&cache, hash);
            let state = match (decks.stem_running(id), decks.stem_waiting(id)) {
                (Some(p), _) if !cached => crate::stems_batch::TrackStems::Running(p),
                (_, true) if !cached => crate::stems_batch::TrackStems::Queued,
                _ => crate::stems_batch::track_state(id, cached),
            };
            let (key, text) = state.view();
            row.stems = key.into();
            row.stems_text = text.into();
        }
    }
    app.browser.tracks.sync(rows, browser::same_row);
    let total: f64 = ex.files.iter().map(|f| f.duration).sum();
    let ui = &app.ui;
    ui.set_sort_column(st.browser.sort.clone().into());
    ui.set_sort_descending(st.browser.descending);
    ui.set_has_selection(!st.selected_ids().is_empty());
    ui.set_selection_count(sel.len() as i32);
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.display().to_string());
    ui.set_node_title(name.into());
    ui.set_node_kind("explorer".into());
    ui.set_explorer_recursive(ex.recursive);
    ui.set_node_sub(
        od_i18n::trf("{} TRACKS  ·  {}", &[&ex.files.len(), &format::time(total)]).into(),
    );
    ui.set_read_only(false);
    ui.set_register_target(SharedString::new());
    drop(st);
    browser::refresh_columns(app);
}

// ── Commands ────────────────────────────────────────────────────────────

/// Shows `dir`'s audio files in the track table.
pub(crate) fn open_folder(app: &App, dir: PathBuf) {
    open_folder_with(app, dir, true);
}

/// Shows `dir`'s audio files; with `expand` its sub-folders show too, as a
/// click does. The controller's encoder passes over folders without opening
/// them.
pub(crate) fn open_folder_with(app: &App, dir: PathBuf, expand: bool) {
    let (generation, untagged) = {
        let mut st = app.state.borrow_mut();
        let paths = list_files(&dir, st.explorer.recursive);
        let files: Vec<ExplorerFile> = paths
            .into_iter()
            .map(|p| match st.lib.track_by_path(&p).ok().flatten() {
                Some(t) => ExplorerFile::from_record(p, &t),
                None => ExplorerFile::from_name(p),
            })
            .collect();
        st.browser.stick = None;
        st.browser.node = None;
        st.browser.rows.clear();
        st.browser.selection.clear();
        st.browser.anchor = None;
        st.browser.flow_selected = None;
        st.browser.search.clear();
        st.browser.sort = String::new();
        st.browser.descending = false;
        st.explorer.close();
        // Selecting a folder also shows its sub-folders.
        if expand {
            st.explorer.expand(&dir);
        }
        st.explorer.open = Some(dir);
        let untagged = files
            .iter()
            .filter(|f| !f.tagged)
            .map(|f| f.path.clone())
            .collect();
        st.explorer.files = files;
        (st.explorer.generation, untagged)
    };
    read_tags_in_background(app, generation, untagged);
    app.ui.set_search_text(SharedString::new());
    app.ui.set_section("library".into());
    browser::refresh_tree(app);
    refresh_tree(app);
    refresh_files(app);
}

/// Loads file `i` of the open folder: adds it to the collection first if
/// needed (in the background), then loads it.
pub(crate) fn activate(app: &App, i: usize, deck: Option<usize>) {
    let target = deck.map(LoadTarget::Deck).unwrap_or(LoadTarget::Free);
    let file = app.state.borrow().explorer.files.get(i).cloned();
    let Some(file) = file else { return };
    match file
        .track
        .filter(|t| app.state.borrow().lib.track(*t).is_ok())
    {
        Some(id) => load(app, id, target),
        None => start_import(app, file, target),
    }
}

/// LOAD / browse press while a folder is shown: handles files that are not
/// in the collection yet. Returns true when it took over.
pub(crate) fn load_selection(app: &App, deck: Option<usize>) -> bool {
    let sel = {
        let st = app.state.borrow();
        if st.explorer.open.is_none() {
            return false;
        }
        st.browser.selection.iter().next_back().copied()
    };
    if let Some(i) = sel {
        activate(app, i, deck);
    }
    true
}

/// A file dropped onto a deck: added to the collection (in the
/// background when it is new), then loaded on `deck` (0-based).
pub(crate) fn import_and_load(app: &App, path: PathBuf, deck: usize) {
    let known = app
        .state
        .borrow()
        .lib
        .track_by_path(&path)
        .ok()
        .flatten()
        .map(|t| t.id);
    match known {
        Some(id) => load(app, id, LoadTarget::Deck(deck)),
        None => {
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            start_import(
                app,
                ExplorerFile {
                    path,
                    title,
                    ..Default::default()
                },
                LoadTarget::Deck(deck),
            );
        }
    }
}

/// A file (dropped from the file manager) shown in Prepare player `n`
/// (1 or 2), added to the collection first when it is not in it yet.
pub(crate) fn import_and_show(app: &App, path: PathBuf, n: u8) {
    let known = app
        .state
        .borrow()
        .lib
        .track_by_path(&path)
        .ok()
        .flatten()
        .map(|t| t.id);
    match known {
        Some(id) if n == 2 => player::load_second(app, id),
        Some(id) => load(app, id, LoadTarget::Player(1)),
        None => {
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            start_import(
                app,
                ExplorerFile {
                    path,
                    title,
                    ..Default::default()
                },
                LoadTarget::Player(n),
            );
        }
    }
}

fn start_import(app: &App, file: ExplorerFile, target: LoadTarget) {
    if !app
        .explorer
        .importing
        .borrow_mut()
        .insert(file.path.clone())
    {
        return;
    }
    let library = app.state.borrow().config.library_path.clone();
    let tx = app.explorer.import_tx.clone();
    app.status(format!("Adding {} to the collection…", file.title));
    let path = file.path;
    std::thread::spawn(move || {
        let result = Library::open(&library)
            .map_err(|e| e.to_string())
            .and_then(|mut lib| import_file(&mut lib, &path).map_err(|e| e.to_string()));
        let _ = tx.send(Imported {
            path,
            result,
            target,
        });
    });
}

/// Makes `id` the current track and loads it as `target` asks.
fn load(app: &App, id: TrackId, target: LoadTarget) {
    if matches!(target, LoadTarget::Player(2)) {
        player::load_second(app, id);
        return;
    }
    {
        let mut st = app.state.borrow_mut();
        if st.player.current != Some(id) {
            st.player.current = Some(id);
            st.player.cursor = 0.0;
        }
    }
    player::refresh_detail(app);
    match target {
        LoadTarget::Deck(d) => decks::load_track(app, d, id, None),
        LoadTarget::Free => decks::load_selected_into_free_deck(app),
        LoadTarget::Player(_) | LoadTarget::Collection => {}
    }
}

/// Row menu actions that work on library tracks (queue, playlists, info,
/// tags, stems, remove…): a selected file of the open folder that is not
/// in the collection yet is added now, so the action reaches it like any
/// library track. Files already there are matched by their stored id or,
/// failing that, by path. Does nothing outside the Explorer.
pub(crate) fn ensure_selection_in_library(app: &App) {
    let files: Vec<(usize, ExplorerFile)> = {
        let st = app.state.borrow();
        if st.explorer.open.is_none() {
            return;
        }
        st.browser
            .selection
            .iter()
            .filter_map(|&i| st.explorer.files.get(i).cloned().map(|f| (i, f)))
            .collect()
    };
    if files.is_empty() {
        return;
    }
    let mut added = 0;
    let mut changed = false;
    for (i, f) in files {
        let known = {
            let st = app.state.borrow();
            f.track
                .filter(|t| st.lib.track(*t).is_ok())
                .or_else(|| st.lib.track_by_path(&f.path).ok().flatten().map(|t| t.id))
        };
        let id = match known {
            Some(id) => id,
            None => {
                if app.state.borrow().read_only() {
                    continue;
                }
                let r = import_file(&mut app.state.borrow_mut().lib, &f.path);
                match r {
                    Ok(id) => {
                        added += 1;
                        crate::browser::request_analysis(app, id);
                        id
                    }
                    Err(e) => {
                        app.status(format!("Could not add {}: {e}", f.path.display()));
                        continue;
                    }
                }
            }
        };
        let mut st = app.state.borrow_mut();
        if let Some(record) = st.lib.track(id).ok()
            && let Some(slot) = st.explorer.files.get_mut(i)
            && slot.track != Some(id)
        {
            *slot = ExplorerFile::from_record(f.path.clone(), &record);
            changed = true;
        }
    }
    if added > 0 {
        let _ = app.analysis.wake.send(());
    }
    // The current track follows the selection (Show info, Show in file
    // manager read it); a file that was not in the collection had none.
    {
        let mut st = app.state.borrow_mut();
        if st.player.current.is_none() {
            let cur = st
                .browser
                .selection
                .iter()
                .find_map(|&i| st.explorer.track_at(i));
            if cur.is_some() {
                st.player.current = cur;
                st.player.cursor = 0.0;
                changed = true;
            }
        }
    }
    if changed {
        browser::refresh_tracks(app);
        browser::refresh_tree(app);
    }
}

/// Row menu Import: adds the selected files of the open folder to the
/// collection (in the background) without loading them.
pub(crate) fn import_selection(app: &App) {
    let files: Vec<ExplorerFile> = {
        let st = app.state.borrow();
        if st.explorer.open.is_none() {
            return;
        }
        st.browser
            .selection
            .iter()
            .filter_map(|i| st.explorer.files.get(*i).cloned())
            .collect()
    };
    let mut queued = 0;
    for f in files {
        if f.track
            .is_some_and(|t| app.state.borrow().lib.track(t).is_ok())
        {
            continue;
        }
        start_import(app, f, LoadTarget::Collection);
        queued += 1;
    }
    if queued == 0 {
        app.status("Already in the collection");
    }
}

/// Row menu **Analyse** in an open folder: a file that is not in the
/// collection is added first (the analysis worker picks it up when the
/// import lands); one that is already there is queued again.
pub(crate) fn analyse_selection(app: &App) {
    let files: Vec<ExplorerFile> = {
        let st = app.state.borrow();
        if st.explorer.open.is_none() {
            return;
        }
        st.browser
            .selection
            .iter()
            .filter_map(|i| st.explorer.files.get(*i).cloned())
            .collect()
    };
    let (mut known, mut added) = (0, 0);
    for f in files {
        match f.track {
            Some(id) => {
                crate::browser::request_analysis(app, id);
                known += 1;
            }
            None => {
                start_import(app, f, LoadTarget::Collection);
                added += 1;
            }
        }
    }
    let _ = app.analysis.wake.send(());
    if added > 0 {
        app.status(format!(
            "Adding {added} to the collection — {known} already queued for analysis"
        ));
    } else if known > 0 {
        app.status("Queued for analysis");
    }
}

/// Frame tick: tag results and finished imports.
pub(crate) fn poll(app: &App) {
    let rt = &app.explorer;
    let tags: Vec<TagResult> = rt.tags_rx.try_iter().collect();
    let imported: Vec<Imported> = rt.import_rx.try_iter().collect();
    if tags.is_empty() && imported.is_empty() {
        return;
    }
    let mut changed = false;
    {
        let mut st = app.state.borrow_mut();
        let generation = st.explorer.generation;
        for t in tags.into_iter().filter(|t| t.generation == generation) {
            let ex = &mut st.explorer;
            if let Some(f) = ex
                .files
                .iter_mut()
                .chain(ex.hidden.iter_mut())
                .find(|f| f.path == t.path && !f.tagged)
            {
                f.title = t.title;
                f.artist = t.artist;
                f.bpm = t.bpm;
                f.duration = t.duration;
                f.tagged = true;
                changed = true;
            }
        }
        // New tags can change what a search matches, or the sort order.
        if changed && (browser::sort_key_known(&st.browser.sort) || !st.browser.search.trim().is_empty()) {
            let (col, desc) = (st.browser.sort.clone(), st.browser.descending);
            let st = &mut *st;
            let search = st.browser.search.clone();
            let key_order = st.settings.key_order();
            st.explorer.filter(&search, &mut st.browser.selection);
            st.explorer.sort(&col, desc, &mut st.browser.selection, key_order);
        }
    }
    for im in imported {
        app.explorer.importing.borrow_mut().remove(&im.path);
        match im.result {
            Ok(id) => {
                let title = {
                    let mut st = app.state.borrow_mut();
                    let record = st.lib.track(id).ok();
                    let ex = &mut st.explorer;
                    if let (Some(f), Some(t)) = (
                        ex.files.iter_mut().chain(ex.hidden.iter_mut()).find(|f| f.path == im.path),
                        record.as_ref(),
                    ) {
                        *f = ExplorerFile::from_record(im.path.clone(), t);
                    }
                    record.map(|t| t.tags.title).unwrap_or_default()
                };
                // Asked for by hand, so it goes ahead of the automatic batch:
                // the queue jumps decks and stem separation instead of
                // waiting for them.
                crate::browser::request_analysis(app, id);
                let _ = app.analysis.wake.send(());
                app.status(format!("Added {title} to the collection — analysing"));
                changed = true;
                load(app, id, im.target);
            }
            Err(e) => app.status(format!("Could not add {}: {e}", im.path.display())),
        }
    }
    if changed {
        crate::browser::refresh_tracks(app);
        browser::refresh_tree(app);
    }
}

/// Re-reads the library side of the open folder: analysis results, tags,
/// rating, ADDED, plays.
///
/// A file that was not in the collection when the folder was listed is also
/// matched **by path**, so a download played or sent to analysis from here
/// starts showing what the library knows the moment it enters — instead of
/// staying a bare file name until the folder is opened again.
pub(crate) fn refresh_library_data(app: &App) {
    let mut st = app.state.borrow_mut();
    if st.explorer.open.is_none() {
        return;
    }
    let st = &mut *st;
    // The files the search hides are kept up to date too.
    for files in [&mut st.explorer.files, &mut st.explorer.hidden] {
        let updates: Vec<(usize, od_library::TrackRecord)> = files
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let looked = match f.track {
                    Some(id) => st.lib.track(id).ok(),
                    None => st.lib.track_by_path(&f.path).ok().flatten(),
                };
                looked.map(|t| (i, t))
            })
            .collect();
        for (i, t) in updates {
            let path = files[i].path.clone();
            files[i] = ExplorerFile::from_record(path, &t);
        }
    }
}

/// "Include subfolders": stored, and the open folder is listed again.
fn set_recursive(app: &App, on: bool) {
    let open = {
        let mut st = app.state.borrow_mut();
        let st = &mut *st;
        st.explorer.recursive = on;
        let _ = st.lib.set_meta(META_RECURSIVE, if on { "1" } else { "0" });
        st.explorer.open.clone()
    };
    match open {
        Some(dir) => open_folder(app, dir),
        None => app.ui.set_explorer_recursive(on),
    }
}

pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    ui.on_explorer_select(handler!(app, |a, row: i32| {
        let path = a.state.borrow().explorer.path_of(row);
        if let Some(p) = path {
            open_folder(&a, p);
        }
    }));
    ui.on_explorer_toggle(handler!(app, |a, row: i32| {
        {
            let mut st = a.state.borrow_mut();
            let Some(p) = st.explorer.path_of(row) else {
                return;
            };
            st.explorer.toggle(&p);
        }
        refresh_tree(&a);
    }));
    ui.on_explorer_set_recursive(handler!(app, |a, on: bool| set_recursive(&a, on)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(mount: &Path, name: &str, total_bytes: u64) -> od_devices::Volume {
        od_devices::Volume {
            mount_point: mount.to_path_buf(),
            name: name.into(),
            fs_type: "exfat".into(),
            total_bytes,
            free_bytes: 0,
            device_node: None,
        }
    }

    #[test]
    fn machine_roots_in_order_without_boot_partitions() {
        let gb = 1024 * 1024 * 1024;
        let home = tree("roots", &["Music", "Downloads"], &[]);
        let vols = vec![
            volume(Path::new("/run/media/gsus/Ventoy"), "Ventoy", 28 * gb),
            volume(Path::new("/run/media/gsus/T9"), "T9", 1800 * gb),
            volume(
                Path::new("/run/media/gsus/VTOYEFI"),
                "VTOYEFI",
                32 * 1024 * 1024,
            ),
            volume(Path::new("/run/media/gsus/BOOT"), "BOOT", 100 * 1024 * 1024),
        ];
        let (roots, names) = machine_roots(Some(home.clone()), vols.clone());
        assert_eq!(
            roots,
            vec![
                home.clone(),
                home.join("Music"),
                PathBuf::from("/"),
                PathBuf::from("/run/media/gsus/T9"),
                PathBuf::from("/run/media/gsus/Ventoy"),
            ]
        );
        assert_eq!(names[&home], "Home");
        assert_eq!(names[Path::new("/")], "/");
        assert_eq!(names[Path::new("/run/media/gsus/T9")], "T9");

        // Without a Music folder, and without a home folder at all.
        let bare = tree("roots-bare", &[], &[]);
        let (roots, _) = machine_roots(Some(bare.clone()), vec![]);
        assert_eq!(roots, vec![bare.clone(), PathBuf::from("/")]);
        let (roots, _) = machine_roots(None, vols);
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/"),
                PathBuf::from("/run/media/gsus/T9"),
                PathBuf::from("/run/media/gsus/Ventoy"),
            ]
        );

        // The rows show the root names.
        let (roots, names) = machine_roots(Some(home.clone()), vec![]);
        let mut st = ExplorerState {
            roots,
            root_names: names,
            ..Default::default()
        };
        let rows = st.rows();
        assert_eq!(
            rows.iter().map(|r| r.name.to_string()).collect::<Vec<_>>(),
            vec!["Home", "Music", "/"]
        );
        assert!(rows.iter().all(|r| r.root));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn boot_volumes_by_size_or_name() {
        let gb = 1024 * 1024 * 1024;
        assert!(boot_volume("VTOYEFI", 0));
        assert!(boot_volume("EFI", 4 * gb));
        assert!(boot_volume("NO NAME", 32 * 1024 * 1024));
        assert!(!boot_volume("T9", 1800 * gb));
        assert!(!boot_volume("Ventoy", 28 * gb));
    }

    #[test]
    fn root_listing_leaves_out_proc_and_sys() {
        let (dirs, _) = list_dir(Path::new("/"));
        assert!(!dirs.is_empty());
        assert!(!dirs.contains(&PathBuf::from("/proc")));
        assert!(!dirs.contains(&PathBuf::from("/sys")));
        assert!(dirs.contains(&PathBuf::from("/home")) || dirs.contains(&PathBuf::from("/usr")));
    }

    #[cfg(unix)]
    #[test]
    fn links_back_to_the_folder_or_a_parent_are_not_listed() {
        use std::os::unix::fs::symlink;
        let root = tree("loops", &["A/B", "A/Other"], &[]);
        let b = root.join("A/B");
        symlink(&b, b.join("itself")).unwrap();
        symlink(root.join("A"), b.join("up")).unwrap();
        symlink(&root, b.join("top")).unwrap();
        symlink(root.join("A/Other"), b.join("other")).unwrap();
        symlink(root.join("missing"), b.join("broken")).unwrap();
        let (dirs, _) = list_dir(&b);
        // The link to a sibling stays; links to itself, its parent, the top
        // and a missing target do not.
        assert_eq!(dirs, vec![b.join("other")]);
        assert!(has_subdirs(&b));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_is_empty() {
        use std::os::unix::fs::PermissionsExt;
        let root = tree("noperm", &["Locked/Inside", "Open"], &[]);
        let locked = root.join("Locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let mut st = ExplorerState {
            roots: vec![root.clone()],
            ..Default::default()
        };
        st.expand(&root);
        st.expand(&locked);
        let rows = st.rows();
        assert_eq!(
            names(&rows),
            vec![
                (root.file_name().unwrap().to_string_lossy().into_owned(), 0),
                ("Locked".into(), 1),
                ("Open".into(), 1)
            ]
        );
        assert!(
            !rows[1].has_children,
            "no expand mark on a folder that cannot be read"
        );
        assert!(list_dir(&locked).0.is_empty());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_names_split_into_artist_and_title() {
        let f = ExplorerFile::from_name(PathBuf::from("/m/Frink - Summa (Original Mix).flac"));
        assert_eq!(
            (f.artist.as_str(), f.title.as_str()),
            ("Frink", "Summa (Original Mix)")
        );
        let g = ExplorerFile::from_name(PathBuf::from("/m/untitled.wav"));
        assert_eq!((g.artist.as_str(), g.title.as_str()), ("", "untitled"));
        assert!(!g.tagged && g.track.is_none());
    }

    #[test]
    fn bpm_tags() {
        assert_eq!(parse_bpm("128"), Some(128.0));
        assert_eq!(parse_bpm(" 127,5 BPM"), Some(127.5));
        assert_eq!(parse_bpm("0"), None);
        assert_eq!(parse_bpm("fast"), None);
    }

    #[test]
    fn hidden_folders() {
        assert!(hidden_dir(".git"));
        assert!(!hidden_dir("Techno"));
    }

    #[test]
    fn lists_audio_files_and_folders() {
        let dir = std::env::temp_dir().join(format!("od-explorer-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        for f in ["b.mp3", "A.flac", "notes.txt", ".x.wav"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let (dirs, files) = list_dir(&dir);
        assert_eq!(dirs, vec![dir.join("Sub")]);
        assert_eq!(files, vec![dir.join("A.flac"), dir.join("b.mp3")]);

        let mut st = ExplorerState {
            roots: vec![dir.clone()],
            ..Default::default()
        };
        let rows = st.rows();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].root && rows[0].has_children && !rows[0].expanded);
        st.expanded.insert(dir.clone());
        let rows = st.rows();
        assert_eq!(
            rows.iter().map(|r| r.name.to_string()).collect::<Vec<_>>()[1],
            "Sub"
        );
        assert_eq!(rows[1].depth, 1);
        assert_eq!(st.path_of(1), Some(dir.join("Sub")));
        // "Sub" has no sub-folders: no expand mark, also once expanded.
        assert!(!rows[1].has_children);
        st.expanded.insert(dir.join("Sub"));
        assert!(!st.rows()[1].has_children);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh directory tree for one test.
    fn tree(name: &str, dirs: &[&str], files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("od-explorer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for d in dirs {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in files {
            std::fs::write(root.join(f), b"").unwrap();
        }
        root
    }

    fn names(rows: &[ExplorerRow]) -> Vec<(String, i32)> {
        rows.iter().map(|r| (r.name.to_string(), r.depth)).collect()
    }

    #[test]
    fn nested_folders_any_depth_listed_lazily() {
        let root = tree(
            "nested",
            &[
                "Sets/2024/Summer/Opening",
                "Sets/2025",
                "Sets/.cache/x",
                "Sets/abc",
            ],
            &[],
        );
        let sets = root.join("Sets");
        let mut st = ExplorerState {
            roots: vec![sets.clone()],
            ..Default::default()
        };
        let rows = st.rows();
        assert_eq!(names(&rows), vec![("Sets".into(), 0)]);
        assert!(rows[0].has_children && !rows[0].expanded);
        // Nothing below the root is listed before it is expanded.
        assert!(st.children.is_empty());

        st.toggle(&sets);
        let rows = st.rows();
        // Hidden and player data folders are skipped; names sort case-insensitively.
        assert_eq!(
            names(&rows),
            vec![
                ("Sets".into(), 0),
                ("2024".into(), 1),
                ("2025".into(), 1),
                ("abc".into(), 1)
            ]
        );
        assert!(rows[0].expanded);
        // Probed one level: only "2024" has sub-folders, so only it gets a mark.
        assert_eq!(
            rows.iter().map(|r| r.has_children).collect::<Vec<_>>(),
            vec![true, true, false, false]
        );
        // "2024" itself is not listed yet.
        assert!(!st.children.contains_key(&sets.join("2024")));

        st.toggle(&sets.join("2024"));
        st.toggle(&sets.join("2024/Summer"));
        let rows = st.rows();
        assert_eq!(
            names(&rows),
            vec![
                ("Sets".into(), 0),
                ("2024".into(), 1),
                ("Summer".into(), 2),
                ("Opening".into(), 3),
                ("2025".into(), 1),
                ("abc".into(), 1)
            ]
        );
        assert_eq!(st.path_of(3), Some(sets.join("2024/Summer/Opening")));
        assert!(!rows[3].has_children);

        // Collapsing hides the subtree; expanding again re-reads the disk.
        st.toggle(&sets.join("2024"));
        assert_eq!(st.rows().len(), 4);
        std::fs::create_dir_all(sets.join("2024/Winter")).unwrap();
        st.toggle(&sets.join("2024"));
        let rows = st.rows();
        assert!(names(&rows).contains(&("Winter".into(), 2)));
        // Summer stayed expanded underneath.
        assert!(names(&rows).contains(&("Opening".into(), 3)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn deep_trees_have_no_depth_limit_in_the_sidebar() {
        let deep: String = (0..40)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let root = tree("deep", &[&deep], &[]);
        let mut st = ExplorerState {
            roots: vec![root.clone()],
            ..Default::default()
        };
        let mut p = root.clone();
        st.toggle(&p);
        for i in 0..40 {
            p = p.join(format!("d{i}"));
            st.toggle(&p);
        }
        let rows = st.rows();
        assert_eq!(rows.len(), 41);
        assert_eq!(rows.last().unwrap().depth, 40);
        assert!(!rows.last().unwrap().has_children);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn selecting_expands_a_folder() {
        let root = tree("select", &["A/B"], &[]);
        let mut st = ExplorerState {
            roots: vec![root.clone()],
            ..Default::default()
        };
        st.expand(&root);
        st.expand(&root.join("A"));
        assert_eq!(names(&st.rows()).len(), 3);
        // A folder without sub-folders shows no expand mark even when "expanded".
        st.expand(&root.join("A/B"));
        let rows = st.rows();
        assert!(!rows[2].has_children && !rows[2].expanded);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn files_of_the_folder_or_all_subfolders() {
        let root = tree(
            "files",
            &["S/b", "S/a/deep", "S/.hidden"],
            &[
                "S/z.mp3",
                "S/A.flac",
                "S/cover.jpg",
                "S/b/b1.wav",
                "S/a/a2.mp3",
                "S/a/A1.aiff",
                "S/a/deep/d.m4a",
                "S/.hidden/h.mp3",
                "S/a/.x.mp3",
            ],
        );
        let s = root.join("S");
        assert_eq!(
            list_files(&s, false),
            vec![s.join("A.flac"), s.join("z.mp3")]
        );
        assert_eq!(
            list_files(&s, true),
            vec![
                s.join("A.flac"),
                s.join("z.mp3"),
                s.join("a/A1.aiff"),
                s.join("a/a2.mp3"),
                s.join("a/deep/d.m4a"),
                s.join("b/b1.wav"),
            ]
        );
        // A folder with only sub-folders lists nothing on its own.
        let empty = tree("files-empty", &["Only/Sub"], &["Only/Sub/x.mp3"]);
        assert!(list_files(&empty.join("Only"), false).is_empty());
        assert_eq!(
            list_files(&empty.join("Only"), true),
            vec![empty.join("Only/Sub/x.mp3")]
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_listing_survives_symlink_loops() {
        let root = tree("loop", &["L/sub"], &["L/sub/x.mp3"]);
        std::os::unix::fs::symlink(root.join("L"), root.join("L/sub/back")).unwrap();
        let files = list_files(&root.join("L"), true);
        assert_eq!(files, vec![root.join("L/sub/x.mp3")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recursive_listing_stops_at_max_depth() {
        let deep: String = (0..MAX_DEPTH + 3)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let root = tree("maxdepth", &[&deep], &[]);
        let mut p = root.clone();
        for i in 0..MAX_DEPTH + 3 {
            p = p.join(format!("d{i}"));
            std::fs::write(p.join("t.mp3"), b"").unwrap();
        }
        // Levels 1..=MAX_DEPTH below the opened folder.
        assert_eq!(list_files(&root, true).len(), MAX_DEPTH);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_sorts_by_the_library_columns() {
        // ADDED, rating and the rest used to compare empty rows here: the
        // folder never reordered. It reads the fields the row carries now.
        let mut st = ExplorerState::default();
        st.files = vec![
            ExplorerFile {
                path: "/b".into(),
                title: "Beta".into(),
                date_added: "2026-12-07T10:00:00Z".into(),
                rating: 2,
                plays: 9,
                ..Default::default()
            },
            ExplorerFile {
                path: "/a".into(),
                title: "Alpha".into(),
                date_added: "2026-12-01T10:00:00Z".into(),
                rating: 5,
                plays: 1,
                ..Default::default()
            },
        ];
        let mut sel = BTreeSet::new();
        st.sort("date_added", false, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].title, "Alpha", "oldest first");
        st.sort("date_added", true, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].title, "Beta", "newest first");
        st.sort("rating", true, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].title, "Alpha");
        st.sort("play_count", true, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].title, "Beta");
    }

    #[test]
    fn sorting_keeps_selection_on_files() {
        let mut st = ExplorerState::default();
        st.files = vec![
            ExplorerFile {
                path: "/b".into(),
                title: "Beta".into(),
                bpm: Some(120.0),
                ..Default::default()
            },
            ExplorerFile {
                path: "/a".into(),
                title: "Alpha".into(),
                bpm: Some(130.0),
                ..Default::default()
            },
        ];
        let mut sel: BTreeSet<usize> = [0].into_iter().collect();
        st.sort("title", false, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].title, "Alpha");
        assert_eq!(sel.iter().copied().collect::<Vec<_>>(), vec![1]);
        st.sort("", false, &mut sel, browser::KeyOrder::Circle);
        assert_eq!(st.files[0].path, PathBuf::from("/a"));
        let rows = file_rows(
            &st.files,
            &sel,
            None,
            od_core::KeyNotation::default(),
            &[],
            |_| Default::default(),
        );
        assert_eq!(rows[0].bpm, "130.0");
        assert!(rows[1].selected);
        assert!(rows[0].id < 0);
    }
}
