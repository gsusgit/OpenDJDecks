//! Soulseek: search the network through the local `soulseek-rs` daemon and
//! download what you pick. Manual only: nothing searches or downloads by
//! itself (no chart, list or shop ever asks it to).
//!
//! The daemon holds the one Soulseek session this computer may have, so the
//! app never logs in itself; it asks the daemon over its Unix socket. A
//! search collects answers for a short window while peers reply, then its
//! results stay on screen. A download is queued with the daemon, which does
//! the transfer; this module polls its progress and can cancel it.

use crate::app::{App, handler};
use crate::models::model;
use crossbeam_channel::{Receiver, Sender};
use od_core::AudioFormat;
use od_soulseek::{
    Client, DaemonStatus, Download, DownloadMetadata, DownloadStatus, Error as DaemonError,
    RemoteFile,
};
use slint::{Model, SharedString};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a search keeps collecting answers.
const WINDOW: Duration = Duration::from_secs(15);
/// How often the daemon is asked for what has arrived (results, progress).
const POLL: Duration = Duration::from_millis(1000);
/// Results beyond this are dropped (a search can find thousands).
const MAX_HITS: usize = 3000;
/// Extensions shown at all: audio, including the ones the app cannot decode
/// (they show, dimmed). Anything else (`.txt`, `.cue`, covers) is left out.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "wave", "aif", "aiff", "aifc", "m4a", "m4b", "mp4", "aac", "alac", "ogg",
    "oga", "opus", "wma", "ape", "wv", "tak", "dsf", "dff",
];

/// The daemon's state as the tab shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Phase {
    /// Nobody asked yet.
    #[default]
    Unknown,
    /// A check is in flight.
    Checking,
    /// Logged in as this account.
    Ready { username: String, version: String },
    /// No usable connection: why, in words.
    Failed(String),
}

/// What the search is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Search {
    #[default]
    Idle,
    /// Collecting answers for `query` until `until`. `generation` is this search's
    /// generation: a later STOP or a new search bumps it, so a late answer
    /// of the previous one is dropped even when the query is the same.
    Collecting {
        query: String,
        until: Instant,
        generation: u64,
    },
    /// The window closed; the results stay on screen.
    Done { query: String, generation: u64 },
}

/// Columns the results can be sorted by. Empty = arrival order.
const SORT_COLUMNS: &[&str] = &[
    "title", "artist", "format", "bitrate", "size", "user", "slot",
];

/// First click on a numeric or slot column: highest / FREE first.
fn default_descending(column: &str) -> bool {
    matches!(column, "bitrate" | "size" | "slot")
}

/// Generation of the search on screen, if any.
fn search_generation(search: &Search) -> Option<u64> {
    match search {
        Search::Collecting { generation, .. } | Search::Done { generation, .. } => {
            Some(*generation)
        }
        Search::Idle => None,
    }
}

/// Whether an answer belongs to the search on screen.
fn results_ours(search: &Search, query: &str, generation: u64) -> bool {
    match search {
        Search::Collecting {
            query: q,
            generation: g,
            ..
        }
        | Search::Done {
            query: q,
            generation: g,
        } => *q == query && *g == generation,
        Search::Idle => false,
    }
}

/// Closes the collecting window and keeps the hits already found.
fn stop_collecting(rt: &mut Runtime) -> bool {
    let Search::Collecting {
        query, generation, ..
    } = &rt.search
    else {
        return false;
    };
    rt.search = Search::Done {
        query: query.clone(),
        generation: *generation,
    };
    rt.note = od_i18n::tr("Search stopped.").to_string();
    rt.error.clear();
    true
}

/// Order of two hits for `column` (always ascending; the caller reverses).
fn cmp_hit(a: &Hit, b: &Hit, column: &str) -> std::cmp::Ordering {
    match column {
        "title" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        "artist" => a.artist.to_lowercase().cmp(&b.artist.to_lowercase()),
        "format" => a.format.cmp(&b.format),
        "bitrate" => a
            .file
            .bitrate_kbps()
            .unwrap_or(0)
            .cmp(&b.file.bitrate_kbps().unwrap_or(0)),
        "size" => a.file.size.cmp(&b.file.size),
        "user" => a.username.to_lowercase().cmp(&b.username.to_lowercase()),
        "slot" => a.slots.cmp(&b.slots),
        _ => std::cmp::Ordering::Equal,
    }
}

/// Sorts the visible hit indices. Arrival order is the tie-breaker.
fn sort_visible(hits: &[Hit], visible: &mut [usize], column: &str, descending: bool) {
    if column.is_empty() || !SORT_COLUMNS.contains(&column) {
        return;
    }
    visible.sort_by(|&ia, &ib| {
        let ord = cmp_hit(&hits[ia], &hits[ib], column);
        let ord = if descending { ord.reverse() } else { ord };
        ord.then(ia.cmp(&ib))
    });
}

/// The quality filter of the results.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    /// Only FLAC.
    pub flac: bool,
    /// Only 320 kbps and up (lossless always passes).
    pub kbps320: bool,
}

/// One file found, with the peer that offers it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hit {
    pub username: String,
    pub slots: u8,
    /// The peer's advertised speed, bytes per second.
    pub speed: u32,
    pub file: RemoteFile,
    /// From the file name ("Artist - Title"), empty when it does not read
    /// that way.
    pub artist: String,
    pub title: String,
    /// The extension, upper case ("FLAC").
    pub format: String,
    /// The app does not decode this format.
    pub unsupported: bool,
}

impl Hit {
    /// Formats without quality loss: the ≥320 filter keeps them.
    fn lossless(&self) -> bool {
        matches!(
            self.format.as_str(),
            "FLAC" | "WAV" | "WAVE" | "AIFF" | "AIF" | "ALAC"
        )
    }

    /// The bitrate as shown ("1411k", "VBR").
    fn quality(&self) -> String {
        match self.file.bitrate_kbps() {
            Some(k) => format!("{k}k"),
            None => "VBR".to_string(),
        }
    }

    /// Whether the filter keeps it.
    fn passes(&self, filter: Filter) -> bool {
        if filter.flac && self.format != "FLAC" {
            return false;
        }
        if filter.kbps320 {
            let enough = self.lossless() || self.file.bitrate_kbps().is_some_and(|k| k >= 320);
            if !enough {
                return false;
            }
        }
        true
    }
}

/// "Artist - Title" read from a file name (the artist is empty when the
/// name does not read that way).
fn split_name(name: &str) -> (String, String) {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base).trim();
    match stem.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => {
            (a.trim().to_string(), t.trim().to_string())
        }
        _ => (String::new(), stem.to_string()),
    }
}

/// A file a peer offered, or none when it is not audio at all.
fn hit(username: &str, slots: u8, speed: u32, file: &RemoteFile) -> Option<Hit> {
    let base = file.basename();
    let ext = Path::new(base)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let (artist, title) = split_name(base);
    Some(Hit {
        username: username.to_string(),
        slots,
        speed,
        file: file.clone(),
        artist,
        title,
        format: ext.to_ascii_uppercase(),
        unsupported: AudioFormat::from_path(Path::new(base)).is_none(),
    })
}

/// Where one of our transfers stands.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TransferState {
    /// In the peer's queue (`Some` holds the position).
    Queued(Option<u32>),
    Running {
        bytes: u64,
        total: u64,
        speed: u64,
    },
    Paused {
        bytes: u64,
        total: u64,
    },
    Done,
    Cancelled,
    Failed(String),
}

impl TransferState {
    /// Still moving or waiting: worth asking again.
    fn active(&self) -> bool {
        matches!(
            self,
            Self::Queued(_) | Self::Running { .. } | Self::Paused { .. }
        )
    }
}

/// A transfer this app started.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transfer {
    pub username: String,
    pub filename: String,
    pub title: String,
    pub size: u64,
    /// Where it lands, on the daemon's host.
    pub directory: String,
    pub state: TransferState,
    /// The daemon has listed it: from then on, its absence means it is gone
    /// (a daemon restart, a removal elsewhere) and the line must not stay.
    listed: bool,
}

/// The daemon's transfer state read as ours.
fn transfer_state(status: &DownloadStatus, queue_position: Option<u32>) -> TransferState {
    match status {
        DownloadStatus::Queued => TransferState::Queued(queue_position),
        DownloadStatus::InProgress {
            bytes_downloaded,
            total_bytes,
            speed_bytes_per_sec,
        } => TransferState::Running {
            bytes: *bytes_downloaded,
            total: *total_bytes,
            speed: *speed_bytes_per_sec,
        },
        DownloadStatus::Paused {
            bytes_downloaded,
            total_bytes,
        } => TransferState::Paused {
            bytes: *bytes_downloaded,
            total: *total_bytes,
        },
        DownloadStatus::Completed { .. } => TransferState::Done,
        DownloadStatus::Cancelled => TransferState::Cancelled,
        DownloadStatus::Failed { reason } => TransferState::Failed(reason.clone()),
        DownloadStatus::TimedOut => {
            TransferState::Failed(od_i18n::tr("The peer did not send it in time.").to_string())
        }
        DownloadStatus::Unknown => TransferState::Failed(
            od_i18n::tr("The daemon reported a state this app does not know.").to_string(),
        ),
    }
}

/// Where the daemon leaves a finished download: its download folder plus the
/// file name without the peer's folders (none when either is unknown).
fn downloaded_path(directory: &str, remote_name: &str) -> Option<PathBuf> {
    let base = remote_name.rsplit(['\\', '/']).next().unwrap_or(remote_name);
    if directory.is_empty() || base.is_empty() {
        return None;
    }
    Some(Path::new(directory).join(base).components().collect())
}

/// Adds the finished downloads to the library in the background (audio files
/// not yet in it); the change shows through the library's change log.
fn import_finished(app: &App, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let library_path = app.state.borrow().config.library_path.clone();
    crate::workers::spawn_import_downloads(
        library_path,
        paths,
        app.worker_tx.clone(),
        app.analysis.wake.clone(),
    );
}

/// One line of the downloads list.
fn transfer_row(t: &Transfer) -> crate::SoulseekTransfer {
    let percent = |bytes: u64, total: u64| -> (f32, u32) {
        let p = if total > 0 {
            (bytes as f64 / total as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        (p, (p * 100.0).round() as u32)
    };
    let (detail, progress, state) = match &t.state {
        TransferState::Queued(Some(p)) => {
            (od_i18n::trf("QUEUED · POSITION {}", &[p]), 0.0, "queued")
        }
        TransferState::Queued(None) => (od_i18n::tr("QUEUED").to_string(), 0.0, "queued"),
        TransferState::Running {
            bytes,
            total,
            speed,
        } => {
            let (p, pc) = percent(*bytes, *total);
            (
                od_i18n::trf("{} % · {}/s", &[&pc, &crate::format::bytes(*speed)]),
                p,
                "running",
            )
        }
        TransferState::Paused { bytes, total } => {
            let (p, pc) = percent(*bytes, *total);
            (od_i18n::trf("PAUSED · {} %", &[&pc]), p, "paused")
        }
        TransferState::Done => (od_i18n::tr("DONE").to_string(), 1.0, "done"),
        TransferState::Cancelled => (od_i18n::tr("CANCELLED").to_string(), 0.0, "cancelled"),
        TransferState::Failed(why) => (od_i18n::trf("FAILED · {}", &[why]), 0.0, "failed"),
    };
    crate::SoulseekTransfer {
        title: t.title.clone().into(),
        detail: detail.into(),
        progress,
        state: state.into(),
    }
}

/// What the daemon answered on its thread.
enum Msg {
    Status(Result<DaemonStatus, String>),
    Started {
        generation: u64,
        result: Result<(), String>,
    },
    Results {
        query: String,
        generation: u64,
        result: Result<Vec<od_soulseek::PeerResults>, String>,
    },
    Downloaded {
        key: (String, String),
        result: Result<(), String>,
    },
    Cancelled {
        key: (String, String),
        result: Result<(), String>,
    },
    Transfers(Result<Vec<Download>, String>),
    Dir(Result<String, String>),
}

pub(crate) struct Runtime {
    pub phase: Phase,
    pub search: Search,
    /// Generation of the search on screen. Bumped on every new search so a
    /// late answer of a stopped one is dropped, even for the same query.
    search_generation: u64,
    /// Column the results are sorted by ("" = arrival order).
    pub sort_column: String,
    /// Sort direction of `sort_column`.
    pub sort_descending: bool,
    /// Every file found for the search, in arrival order.
    pub hits: Vec<Hit>,
    /// Peers that have answered it.
    pub peers: HashSet<String>,
    pub filter: Filter,
    /// (peer, remote name) of the selected line.
    pub selected: Option<(String, String)>,
    /// The lines on screen, as indices into `hits` (a click maps through it).
    pub visible: Vec<usize>,
    /// The result lines, bound once: a refresh updates them in place, so a
    /// click does not recreate them (a double click still forms).
    pub rows: crate::models::Rows<crate::SoulseekRow>,
    /// The transfers this app started, in the order they were queued.
    pub transfers: Vec<Transfer>,
    /// Where the daemon lands downloads (last seen).
    pub directory: String,
    /// The folder the daemon was told to use (so it is told once).
    dir_synced: Option<String>,
    /// Why the last action failed.
    pub error: String,
    /// What just happened that is worth a word on the search's line: a file
    /// queued, or a search written from Beatport or Spotify ("" = nothing).
    pub note: String,
    /// The field was written by a handoff and not searched yet.
    pub handed: bool,
    /// Files already taken, so a poll adds only what is new.
    seen: HashSet<(String, String)>,
    /// (peer, remote name) of the transfers that are ours.
    mine: HashSet<(String, String)>,
    /// When the daemon was last asked for results.
    polled: Option<Instant>,
    /// When it was last asked for transfer progress.
    transfers_polled: Option<Instant>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::Unknown,
            search: Search::Idle,
            search_generation: 0,
            sort_column: String::new(),
            sort_descending: false,
            hits: Vec::new(),
            peers: HashSet::new(),
            filter: Filter::default(),
            selected: None,
            visible: Vec::new(),
            rows: crate::models::Rows::default(),
            transfers: Vec::new(),
            directory: String::new(),
            dir_synced: None,
            error: String::new(),
            note: String::new(),
            handed: false,
            seen: HashSet::new(),
            mine: HashSet::new(),
            polled: None,
            transfers_polled: None,
            tx,
            rx,
        }
    }
}

/// The socket the setting asks for ("" = the daemon's default one).
fn socket(app: &App) -> String {
    app.state
        .borrow()
        .settings
        .soulseek
        .socket
        .trim()
        .to_string()
}

/// The download folder the settings ask for ("" = the daemon's own).
fn folder_setting(app: &App) -> String {
    app.state
        .borrow()
        .settings
        .soulseek
        .download_dir
        .trim()
        .to_string()
}

/// Why an answer does not count as a usable connection (pure).
pub(crate) fn unusable(status: &DaemonStatus) -> Option<String> {
    if status.displaced() {
        Some(
            od_i18n::tr(
                "Another program logged in with this Soulseek account; restart soulseek-rs daemon.",
            )
            .into(),
        )
    } else if status.disconnected() {
        Some(
            od_i18n::tr("The Soulseek server connection dropped; the daemon reconnects by itself.")
                .into(),
        )
    } else if status.username.trim().is_empty() {
        Some(od_i18n::tr("The daemon is not logged in.").into())
    } else {
        None
    }
}

/// The connection's state ("unknown" | "checking" | "ready" | "failed") and
/// its text.
pub(crate) fn view(phase: &Phase) -> (&'static str, String) {
    match phase {
        Phase::Unknown => ("unknown", od_i18n::tr("Not checked yet.").to_string()),
        Phase::Checking => (
            "checking",
            od_i18n::tr("Asking the soulseek-rs daemon…").to_string(),
        ),
        Phase::Ready { username, version } => (
            "ready",
            od_i18n::trf("Connected as {} · soulseek-rs {}", &[username, version]),
        ),
        Phase::Failed(why) => ("failed", why.clone()),
    }
}

/// Where the search stands, for the page's colours and words (pure):
/// "error" | "searching" | "handed" | "queued" | "idle" | "empty" |
/// "filtered" | "done".
pub(crate) fn search_state(rt: &Runtime) -> &'static str {
    if !rt.error.is_empty() {
        return "error";
    }
    match &rt.search {
        Search::Collecting { .. } => "searching",
        _ if rt.handed => "handed",
        _ if !rt.note.is_empty() && !rt.hits.is_empty() => "queued",
        Search::Idle => "idle",
        Search::Done { .. } => {
            if rt.hits.is_empty() {
                "empty"
            } else if !rt.hits.iter().any(|h| h.passes(rt.filter)) {
                "filtered"
            } else {
                "done"
            }
        }
    }
}

/// What a result line says about our download of that very file: its state,
/// a short word for the SLOT column and how far it is ("" = not taken).
fn taken(t: &Transfer) -> (&'static str, String, f32) {
    let row = transfer_row(t);
    let text = match &t.state {
        TransferState::Queued(_) => od_i18n::tr("QUEUED").to_string(),
        TransferState::Running { .. } => format!("{} %", (row.progress * 100.0).round() as u32),
        TransferState::Paused { .. } => od_i18n::tr("PAUSED").to_string(),
        TransferState::Done => od_i18n::tr("DONE").to_string(),
        TransferState::Failed(_) => od_i18n::tr("FAILED").to_string(),
        TransferState::Cancelled => String::new(),
    };
    let state = match &t.state {
        TransferState::Queued(_) => "queued",
        TransferState::Running { .. } => "running",
        TransferState::Paused { .. } => "paused",
        TransferState::Done => "done",
        TransferState::Failed(_) => "failed",
        TransferState::Cancelled => "cancelled",
    };
    (state, text, row.progress)
}

/// The line under the Downloads title: how many are under way, done,
/// failed and cancelled ("" with no downloads).
fn downloads_line(transfers: &[Transfer]) -> String {
    let count = |f: fn(&TransferState) -> bool| transfers.iter().filter(|t| f(&t.state)).count();
    let active = count(|s| s.active());
    let done = count(|s| matches!(s, TransferState::Done));
    let failed = count(|s| matches!(s, TransferState::Failed(_)));
    let cancelled = count(|s| matches!(s, TransferState::Cancelled));
    let mut parts = Vec::new();
    if active > 0 {
        parts.push(od_i18n::trf("{} under way", &[&active]));
    }
    if done > 0 {
        parts.push(od_i18n::trf("{} done", &[&done]));
    }
    if failed > 0 {
        parts.push(od_i18n::trf("{} failed", &[&failed]));
    }
    if cancelled > 0 {
        parts.push(od_i18n::trf("{} cancelled", &[&cancelled]));
    }
    parts.join(" · ")
}

/// A handoff from Beatport or Spotify wrote the field: the line says so and
/// SEARCH waits, lit, for him to press it (nothing searches by itself).
pub(crate) fn handed(app: &App, from: &str) {
    {
        let mut rt = app.soulseek.borrow_mut();
        rt.error.clear();
        rt.note = od_i18n::trf("Written from {}: press Enter or SEARCH", &[&from]);
        rt.handed = true;
    }
    refresh(app);
}

/// The search's line under the field (pure).
pub(crate) fn search_text(rt: &Runtime) -> String {
    if !rt.error.is_empty() {
        return rt.error.clone();
    }
    match &rt.search {
        Search::Idle if !rt.note.is_empty() => rt.note.clone(),
        Search::Idle => od_i18n::tr("Type what you are looking for and press SEARCH.").to_string(),
        Search::Collecting { .. } => od_i18n::trf(
            "Searching… {} files from {} peers",
            &[&rt.hits.len(), &rt.peers.len()],
        ),
        Search::Done { .. } => {
            let shown = rt.hits.iter().filter(|h| h.passes(rt.filter)).count();
            let base = if rt.hits.is_empty() {
                if rt.note.is_empty() {
                    od_i18n::tr("Nothing answered this search.").to_string()
                } else {
                    rt.note.clone()
                }
            } else if shown < rt.hits.len() {
                od_i18n::trf("{} of {} files match the filter", &[&shown, &rt.hits.len()])
            } else {
                od_i18n::trf("{} files from {} peers", &[&rt.hits.len(), &rt.peers.len()])
            };
            if rt.note.is_empty() || rt.hits.is_empty() {
                base
            } else {
                format!("{base} · {}", rt.note)
            }
        }
    }
}

/// Shows an error on the search's line.
fn fail(app: &App, why: String) {
    app.soulseek.borrow_mut().error = why;
    refresh(app);
}

fn spawn(name: &'static str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(|_| ())
}

/// Asks the daemon, and starts it when it is not running (unless the
/// setting says otherwise). The waiting runs on the thread: a fresh daemon
/// needs a moment to bind its socket and log in.
pub(crate) fn connect(app: &App, start: bool) {
    if matches!(app.soulseek.borrow().phase, Phase::Checking) {
        return;
    }
    app.soulseek.borrow_mut().phase = Phase::Checking;
    refresh(app);
    let socket = socket(app);
    let auto = start && app.state.borrow().settings.soulseek.auto_start;
    let tx = app.soulseek.borrow().tx.clone();
    let spawned = spawn("od-soulseek", move || {
        let client = Client::from_setting(&socket);
        // On demand: the daemon is only started when soulseek-rs has an
        // account saved; otherwise it would sit there logged out.
        let answer = connect_daemon(&client, auto && od_soulseek::saved_account());
        let _ = tx.send(Msg::Status(answer.map_err(|e| e.to_string())));
    });
    if let Err(e) = spawned {
        app.soulseek.borrow_mut().phase = Phase::Failed(e.to_string());
        refresh(app);
    }
}

/// One status call, starting the daemon first when it is not there and the
/// settings allow it. Touches no UI, so it is safe on a thread.
fn connect_daemon(client: &Client, auto: bool) -> Result<DaemonStatus, DaemonError> {
    let first = client.status();
    if let Ok(status) = &first {
        if unusable(status).is_none() {
            return Ok(status.clone());
        }
    }
    if !auto || !matches!(first, Err(DaemonError::Unreachable(..))) {
        return first;
    }
    launch_daemon().map_err(|why| DaemonError::Io(std::io::Error::other(why)))?;
    // The daemon binds its socket and logs in within a second or two.
    let mut last = first;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(400));
        match client.status() {
            Ok(status) if unusable(&status).is_none() => return Ok(status),
            other => last = other,
        }
    }
    last
}

/// Starts `soulseek-rs daemon` in the background (no terminal, logs
/// dropped): it keeps the one Soulseek session this machine may have.
fn launch_daemon() -> Result<(), String> {
    let bin = daemon_binary().ok_or_else(|| {
        od_i18n::tr("soulseek-rs is not installed (looked in PATH and ~/.cargo/bin).").to_string()
    })?;
    // Its own log, next to the app's data: what the daemon says about a
    // transfer is the only trace there is when one misbehaves.
    let log = od_library::data_dir().join("soulseek-rs.log");
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::process::Command::new(&bin)
        .arg("--log-file")
        .arg(&log)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", bin.display()))
}

/// `soulseek-rs` from PATH, else from `~/.cargo/bin` (a desktop session's
/// PATH often lacks it).
fn daemon_binary() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join("soulseek-rs");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let home = std::env::var_os("HOME")?;
    let p = std::path::PathBuf::from(home).join(".cargo/bin/soulseek-rs");
    p.is_file().then_some(p)
}

/// Puts the text in the field on the wire; one search at a time.
pub(crate) fn search(app: &App) {
    let query = app.ui.get_soulseek_query().trim().to_string();
    if query.is_empty() {
        fail(
            app,
            od_i18n::tr("Type what you are looking for first.").into(),
        );
        return;
    }
    if !matches!(app.soulseek.borrow().phase, Phase::Ready { .. }) {
        fail(
            app,
            od_i18n::tr("Connect to the soulseek-rs daemon first.").into(),
        );
        return;
    }
    if matches!(app.soulseek.borrow().search, Search::Collecting { .. }) {
        return;
    }
    let generation = {
        let mut rt = app.soulseek.borrow_mut();
        rt.hits.clear();
        rt.peers.clear();
        rt.seen.clear();
        rt.selected = None;
        rt.visible.clear();
        rt.error.clear();
        rt.note.clear();
        rt.handed = false;
        rt.search_generation = rt.search_generation.saturating_add(1);
        let generation = rt.search_generation;
        rt.search = Search::Collecting {
            query: query.clone(),
            until: Instant::now() + WINDOW,
            generation,
        };
        rt.polled = None;
        generation
    };
    app.state.borrow_mut().change_settings(|s| {
        crate::settings::remember_soulseek_search(&mut s.soulseek.recent_searches, &query);
    });
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    let started_query = query.clone();
    if let Err(e) = spawn("od-soulseek-search", move || {
        let result = Client::from_setting(&socket)
            .start_search(&started_query)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Started { generation, result });
    }) {
        fail(app, e.to_string());
        return;
    }
    poll_results(app);
    refresh(app);
}

/// Stops the search in flight: SEARCH comes back, the files already found stay.
pub(crate) fn stop(app: &App) {
    if stop_collecting(&mut app.soulseek.borrow_mut()) {
        refresh(app);
    }
}

/// True when the RECENT menu already shows `history`.
fn history_matches(app: &App, history: &[SharedString]) -> bool {
    let current = app.ui.get_soulseek_history();
    current.row_count() == history.len()
        && history
            .iter()
            .enumerate()
            .all(|(i, q)| current.row_data(i).as_ref() == Some(q))
}

/// A previous search: put it in the field and run it. A search still
/// collecting is stopped first, so the wait does not block the reuse.
fn pick_history(app: &App, query: &str) {
    let q = query.trim();
    if q.is_empty() {
        return;
    }
    app.ui.set_soulseek_query(q.into());
    if matches!(app.soulseek.borrow().search, Search::Collecting { .. }) {
        stop_collecting(&mut app.soulseek.borrow_mut());
    }
    search(app);
}

/// Click on a results header: sort by that column, or reverse it.
fn sort_by(app: &App, column: &str) {
    if !SORT_COLUMNS.contains(&column) {
        return;
    }
    {
        let mut rt = app.soulseek.borrow_mut();
        if rt.sort_column == column {
            rt.sort_descending = !rt.sort_descending;
        } else {
            rt.sort_column = column.to_string();
            rt.sort_descending = default_descending(column);
        }
    }
    refresh(app);
}

/// Asks the daemon for everything that has answered the collecting search.
fn poll_results(app: &App) {
    let (query, generation, socket, tx) = {
        let rt = app.soulseek.borrow();
        let Search::Collecting {
            query, generation, ..
        } = &rt.search
        else {
            return;
        };
        (query.clone(), *generation, socket(app), rt.tx.clone())
    };
    app.soulseek.borrow_mut().polled = Some(Instant::now());
    if let Err(e) = spawn("od-soulseek-results", move || {
        let result = Client::from_setting(&socket)
            .search_results(&query)
            .map(|r| r.results)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Results {
            query,
            generation,
            result,
        });
    }) {
        fail(app, e.to_string());
    }
}

/// The selected result line, if any.
fn selected_hit(app: &App) -> Option<Hit> {
    let rt = app.soulseek.borrow();
    let (user, name) = rt.selected.as_ref()?;
    rt.hits
        .iter()
        .find(|h| &h.username == user && &h.file.name == name)
        .cloned()
}

/// Queues the selected file with the daemon.
pub(crate) fn download(app: &App) {
    let Some(hit) = selected_hit(app) else {
        fail(app, od_i18n::tr("Select a file to download first.").into());
        return;
    };
    if !matches!(app.soulseek.borrow().phase, Phase::Ready { .. }) {
        fail(
            app,
            od_i18n::tr("Connect to the soulseek-rs daemon first.").into(),
        );
        return;
    }
    if hit.unsupported {
        fail(
            app,
            od_i18n::tr("The app cannot import this format.").into(),
        );
        return;
    }
    let key = (hit.username.clone(), hit.file.name.clone());
    {
        let mut rt = app.soulseek.borrow_mut();
        // Only a transfer still moving blocks a second copy of the file: a
        // finished line stays on screen and lets the file be taken again.
        if rt
            .transfers
            .iter()
            .any(|t| t.state.active() && t.username == key.0 && t.filename == key.1)
        {
            return;
        }
        let directory = rt.directory.clone();
        rt.transfers.push(Transfer {
            username: key.0.clone(),
            filename: key.1.clone(),
            title: hit.title.clone(),
            size: hit.file.size,
            directory,
            state: TransferState::Queued(None),
            listed: false,
        });
        rt.mine.insert(key.clone());
        rt.transfers_polled = None;
        rt.error.clear();
        // The feedback of the double click: said on the line, and the
        // result line itself turns QUEUED (refresh).
        rt.note = od_i18n::trf("Queued: {}. Follow it in Downloads", &[&hit.title]);
    }
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    let (username, filename) = (hit.username.clone(), hit.file.name.clone());
    let size = hit.file.size;
    let metadata = DownloadMetadata {
        bitrate: hit.file.bitrate_kbps(),
        length_seconds: hit.file.length_seconds(),
        peer_free_slots: Some(hit.slots),
        peer_upload_speed: Some(hit.speed),
    };
    if let Err(e) = spawn("od-soulseek-download", move || {
        let result = Client::from_setting(&socket)
            .start_download(&username, &filename, size, metadata)
            .map(|_| ())
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Downloaded { key, result });
    }) {
        fail(app, e.to_string());
        return;
    }
    refresh(app);
}

/// Stops one of our transfers (the daemon deletes its partial file).
pub(crate) fn cancel(app: &App, row: i32) {
    let key = {
        let rt = app.soulseek.borrow();
        usize::try_from(row)
            .ok()
            .and_then(|i| rt.transfers.get(i))
            .map(|t| (t.username.clone(), t.filename.clone()))
    };
    let Some(key) = key else { return };
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    let (username, filename) = key.clone();
    if let Err(e) = spawn("od-soulseek-cancel", move || {
        let result = Client::from_setting(&socket)
            .cancel_download(&username, &filename)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Cancelled { key, result });
    }) {
        fail(app, e.to_string());
    }
}

/// Removes a finished line from the list (the file stays where it landed).
pub(crate) fn clear(app: &App, row: i32) {
    {
        let mut rt = app.soulseek.borrow_mut();
        let Ok(i) = usize::try_from(row) else { return };
        if i >= rt.transfers.len() {
            return;
        }
        let t = rt.transfers.remove(i);
        rt.mine.remove(&(t.username, t.filename));
    }
    refresh(app);
}

/// Takes the finished, failed and cancelled lines off the list (the files
/// stay where they landed); downloads under way or queued stay.
pub(crate) fn clear_completed(app: &App) {
    {
        let mut rt = app.soulseek.borrow_mut();
        let rt = &mut *rt;
        let gone: Vec<(String, String)> = rt
            .transfers
            .iter()
            .filter(|t| !t.state.active())
            .map(|t| (t.username.clone(), t.filename.clone()))
            .collect();
        rt.transfers.retain(|t| t.state.active());
        for key in gone {
            rt.mine.remove(&key);
        }
    }
    refresh(app);
}

/// Empties the download list: every download under way or queued is stopped
/// through the daemon (as its CANCEL does; the partial file is deleted), and
/// every finished, failed or cancelled line is taken off the list. A stopped
/// download leaves the list by itself once the daemon reports it cancelled.
pub(crate) fn clear_all(app: &App) {
    let active: Vec<(String, String)> = app
        .soulseek
        .borrow()
        .transfers
        .iter()
        .filter(|t| t.state.active())
        .map(|t| (t.username.clone(), t.filename.clone()))
        .collect();
    clear_completed(app);
    if active.is_empty() {
        return;
    }
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    for key in active {
        let tx = tx.clone();
        let socket = socket.clone();
        let (username, filename) = key.clone();
        if let Err(e) = spawn("od-soulseek-cancel", move || {
            let result = Client::from_setting(&socket)
                .cancel_download(&username, &filename)
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Cancelled { key, result });
        }) {
            fail(app, e.to_string());
        }
    }
    app.soulseek.borrow_mut().transfers_polled = None;
}

/// Sets a transfer's state by its key.
fn set_transfer_state(app: &App, key: &(String, String), state: TransferState) {
    if let Some(t) = app
        .soulseek
        .borrow_mut()
        .transfers
        .iter_mut()
        .find(|t| t.username == key.0 && t.filename == key.1)
    {
        t.state = state;
    }
}

/// Asks the daemon how our transfers are doing.
fn poll_transfers(app: &App) {
    let (socket, tx) = {
        let rt = app.soulseek.borrow();
        (socket(app), rt.tx.clone())
    };
    app.soulseek.borrow_mut().transfers_polled = Some(Instant::now());
    if let Err(e) = spawn("od-soulseek-transfers", move || {
        let result = Client::from_setting(&socket)
            .downloads()
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Transfers(result));
    }) {
        fail(app, e.to_string());
    }
}

/// Frame tick: the daemon's answers, the search window and the progress.
pub(crate) fn poll(app: &App) {
    let msgs: Vec<Msg> = app.soulseek.borrow().rx.try_iter().collect();
    let mut changed = false;
    for msg in msgs {
        changed |= apply(app, msg);
    }
    let mut fetch = false;
    let mut fetch_transfers = false;
    {
        let mut rt = app.soulseek.borrow_mut();
        if let Search::Collecting { until, .. } = rt.search {
            if Instant::now() >= until {
                let (query, generation) = match &rt.search {
                    Search::Collecting {
                        query, generation, ..
                    } => (query.clone(), *generation),
                    _ => (String::new(), 0),
                };
                rt.search = Search::Done { query, generation };
                changed = true;
            } else if rt.polled.is_none_or(|t| t.elapsed() >= POLL) {
                fetch = true;
            }
        }
        if rt.transfers.iter().any(|t| t.state.active())
            && rt.transfers_polled.is_none_or(|t| t.elapsed() >= POLL)
        {
            fetch_transfers = true;
        }
    }
    if fetch {
        poll_results(app);
    }
    if fetch_transfers {
        poll_transfers(app);
    }
    if changed {
        refresh(app);
    }
}

/// Drops the lines the daemon listed before and no longer does: a transfer
/// it forgot (a daemon restart, a removal elsewhere) must not sit in the
/// list for ever, and its key leaves `mine` so the next poll does not add it
/// back. A line the daemon has never listed yet (just queued) stays.
fn prune_gone(
    transfers: &mut Vec<Transfer>,
    mine: &mut HashSet<(String, String)>,
    listed: &HashSet<(String, String)>,
) -> bool {
    let mut dropped = Vec::new();
    transfers.retain(|t| {
        let key = (t.username.clone(), t.filename.clone());
        let gone = t.listed && t.state.active() && !listed.contains(&key);
        if gone {
            dropped.push(key);
        }
        !gone
    });
    for key in &dropped {
        mine.remove(key);
    }
    !dropped.is_empty()
}

/// Applies one answer; true when the screen changes.
fn apply(app: &App, msg: Msg) -> bool {
    match msg {
        Msg::Status(answer) => {
            let (phase, dir) = match &answer {
                Err(why) => (Phase::Failed(why.clone()), None),
                Ok(status) => (
                    match unusable(status) {
                        Some(why) => Phase::Failed(why),
                        None => Phase::Ready {
                            username: status.username.clone(),
                            version: status.daemon_version.clone(),
                        },
                    },
                    Some(status.download_dir.clone()),
                ),
            };
            {
                let mut rt = app.soulseek.borrow_mut();
                rt.phase = phase;
                if let Some(d) = dir {
                    rt.directory = d;
                }
            }
            sync_folder(app);
            true
        }
        Msg::Started {
            generation, result, ..
        } => {
            // An answer to a search that was replaced meanwhile is dropped.
            if search_generation(&app.soulseek.borrow().search) != Some(generation) {
                return false;
            }
            if let Some(why) = result.err() {
                fail(app, why);
                return true;
            }
            false
        }
        Msg::Results {
            query,
            generation,
            result,
        } => {
            let mut rt = app.soulseek.borrow_mut();
            if !results_ours(&rt.search, &query, generation) {
                return false;
            }
            let peers = match result {
                Err(why) => {
                    rt.error = why;
                    return true;
                }
                Ok(peers) => peers,
            };
            rt.error.clear();
            let mut added = false;
            let mut answered: Vec<String> = Vec::new();
            for peer in peers {
                for file in &peer.files {
                    if rt.hits.len() >= MAX_HITS {
                        break;
                    }
                    let key = (peer.username.clone(), file.name.clone());
                    if !rt.seen.insert(key) {
                        continue;
                    }
                    if let Some(h) = hit(&peer.username, peer.slots, peer.speed, file) {
                        rt.hits.push(h);
                        added = true;
                    }
                }
                if !peer.files.is_empty() {
                    answered.push(peer.username);
                }
            }
            for user in answered {
                if rt.peers.insert(user) {
                    added = true;
                }
            }
            added
        }
        Msg::Downloaded { key, result } => match result {
            Ok(()) => false,
            Err(why) => {
                set_transfer_state(app, &key, TransferState::Failed(why));
                true
            }
        },
        Msg::Cancelled { key, result } => match result {
            Ok(()) => false,
            Err(why) => {
                set_transfer_state(app, &key, TransferState::Failed(why));
                true
            }
        },
        Msg::Transfers(result) => {
            let mut rt = app.soulseek.borrow_mut();
            let list = match result {
                Err(why) => {
                    rt.error = why;
                    return true;
                }
                Ok(list) => list,
            };
            let mut changed = false;
            let mut listed: HashSet<(String, String)> = HashSet::new();
            // Transfers that reached DONE in this answer.
            let mut finished: Vec<PathBuf> = Vec::new();
            for d in list {
                let key = (d.username.clone(), d.filename.clone());
                if !rt.mine.contains(&key) {
                    continue;
                }
                listed.insert(key.clone());
                let state = transfer_state(&d.status, d.queue_position);
                // A cancelled transfer leaves the list by itself (and its key
                // goes too, or the next poll would add it back).
                if state == TransferState::Cancelled {
                    rt.transfers
                        .retain(|t| t.username != d.username || t.filename != d.filename);
                    rt.mine.remove(&key);
                    changed = true;
                    continue;
                }
                match rt
                    .transfers
                    .iter_mut()
                    .find(|t| t.username == d.username && t.filename == d.filename)
                {
                    Some(t) => {
                        t.listed = true;
                        changed |= t.state != state;
                        let just_done =
                            state == TransferState::Done && t.state != TransferState::Done;
                        t.state = state;
                        if !d.download_directory.is_empty() && t.directory != d.download_directory {
                            t.directory = d.download_directory.clone();
                            changed = true;
                        }
                        if just_done {
                            finished.extend(downloaded_path(&t.directory, &t.filename));
                        }
                    }
                    None => {
                        if state == TransferState::Done {
                            finished.extend(downloaded_path(&d.download_directory, &d.filename));
                        }
                        rt.transfers.push(Transfer {
                            username: d.username.clone(),
                            filename: d.filename.clone(),
                            title: split_name(&d.filename).1,
                            size: d.size,
                            directory: d.download_directory.clone(),
                            state,
                            listed: true,
                        });
                        changed = true;
                    }
                }
            }
            {
                let rt = &mut *rt;
                changed |= prune_gone(&mut rt.transfers, &mut rt.mine, &listed);
            }
            drop(rt);
            import_finished(app, finished);
            changed
        }
        Msg::Dir(result) => {
            match result {
                Ok(dir) => {
                    app.soulseek.borrow_mut().dir_synced = Some(dir.clone());
                    app.status(od_i18n::trf("Downloads go to {}", &[&dir]));
                }
                Err(why) => {
                    app.status(od_i18n::trf(
                        "Could not set the download folder: {}",
                        &[&why],
                    ));
                }
            }
            false
        }
    }
}

/// Pushes the results and the transfers into the tab, and the connection's
/// state and settings into the Preferences page.
pub(crate) fn refresh(app: &App) {
    let (
        transfers,
        line,
        searching,
        flac,
        kbps,
        state,
        active,
        finished,
        summary,
        sort_column,
        sort_descending,
    ) = {
        let mut rt = app.soulseek.borrow_mut();
        let selected = rt.selected.clone();
        let mut visible = Vec::new();
        for (i, h) in rt.hits.iter().enumerate() {
            if h.passes(rt.filter) {
                visible.push(i);
            }
        }
        sort_visible(&rt.hits, &mut visible, &rt.sort_column, rt.sort_descending);
        let mut rows = Vec::new();
        for &i in &visible {
            let h = &rt.hits[i];
            let (taken_state, taken_text, taken_progress) = rt
                .transfers
                .iter()
                .rev()
                .find(|t| t.username == h.username && t.filename == h.file.name)
                .map(taken)
                .unwrap_or(("", String::new(), 0.0));
            rows.push(crate::SoulseekRow {
                title: h.title.clone().into(),
                artist: h.artist.clone().into(),
                format: h.format.clone().into(),
                quality: h.quality().into(),
                size: crate::format::bytes(h.file.size).into(),
                user: h.username.clone().into(),
                slots: h.slots as i32,
                access: if h.slots > 0 {
                    od_i18n::tr("FREE")
                } else {
                    od_i18n::tr("QUEUE")
                }
                .into(),
                unsupported: h.unsupported,
                selected: selected
                    .as_ref()
                    .is_some_and(|(u, n)| u == &h.username && n == &h.file.name),
                taken: taken_state.into(),
                taken_text: taken_text.into(),
                taken_progress,
            });
        }
        rt.visible = visible;
        rt.rows.sync_eq(rows);
        (
            rt.transfers.iter().map(transfer_row).collect::<Vec<_>>(),
            search_text(&rt),
            matches!(rt.search, Search::Collecting { .. }),
            rt.filter.flac,
            rt.filter.kbps320,
            search_state(&rt),
            rt.transfers.iter().filter(|t| t.state.active()).count(),
            rt.transfers.iter().filter(|t| !t.state.active()).count(),
            downloads_line(&rt.transfers),
            rt.sort_column.clone(),
            rt.sort_descending,
        )
    };
    let history: Vec<SharedString> = app
        .state
        .borrow()
        .settings
        .soulseek
        .recent_searches
        .iter()
        .map(|q| SharedString::from(q.as_str()))
        .collect();
    app.ui.set_soulseek_transfers(model(transfers));
    app.ui.set_soulseek_search_text(line.into());
    app.ui.set_soulseek_searching(searching);
    app.ui.set_soulseek_flac(flac);
    app.ui.set_soulseek_kbps(kbps);
    app.ui.set_soulseek_search_state(state.into());
    app.ui.set_soulseek_active(active as i32);
    app.ui.set_soulseek_finished(finished as i32);
    app.ui.set_soulseek_downloads_line(summary.into());
    // Replacing the model rebuilds the RECENT menu and drops the click.
    if !history_matches(app, &history) {
        app.ui.set_soulseek_history(model(history));
    }
    app.ui.set_soulseek_sort_column(sort_column.into());
    app.ui.set_soulseek_sort_descending(sort_descending);
    crate::preferences::refresh_soulseek(app);
}

/// The connection's state and settings, as the Preferences page shows them.
pub(crate) struct Prefs {
    pub state: &'static str,
    pub text: String,
    pub socket: String,
    /// The socket used when the field is empty.
    pub default: String,
    pub dir: String,
    /// Where the daemon lands downloads now.
    pub default_dir: String,
    pub auto_start: bool,
    pub busy: bool,
}

pub(crate) fn prefs(app: &App) -> Prefs {
    let phase = app.soulseek.borrow().phase.clone();
    let (state, text) = view(&phase);
    Prefs {
        state,
        text,
        socket: socket(app),
        default: od_soulseek::default_socket().display().to_string(),
        dir: folder_setting(app),
        default_dir: app.soulseek.borrow().directory.clone(),
        auto_start: app.state.borrow().settings.soulseek.auto_start,
        busy: matches!(phase, Phase::Checking),
    }
}

/// The tab was opened: show the state and ask the daemon again (starting it
/// when the settings allow and it is not running).
pub(crate) fn opened(app: &App) {
    refresh(app);
    if app.state.borrow().config.headless {
        return;
    }
    if !matches!(app.soulseek.borrow().phase, Phase::Checking) {
        connect(app, true);
    }
}

/// The socket field: stored, then the daemon is asked at the new address.
pub(crate) fn set_socket(app: &App, text: &str) {
    let clean = text.trim().to_string();
    app.state
        .borrow_mut()
        .change_settings(|s| s.soulseek.socket = clean.clone());
    app.soulseek.borrow_mut().phase = Phase::Unknown;
    refresh(app);
    if !app.state.borrow().config.headless {
        connect(app, true);
    }
}

/// Whether the app starts the daemon with it.
pub(crate) fn set_auto_start(app: &App, on: bool) {
    app.state
        .borrow_mut()
        .change_settings(|s| s.soulseek.auto_start = on);
    refresh(app);
}

/// The download folder: stored, then given to the daemon so new transfers
/// land there (the daemon's own clients' too, until it changes again).
pub(crate) fn set_download_dir(app: &App, text: &str) {
    let clean = text.trim().to_string();
    app.state
        .borrow_mut()
        .change_settings(|s| s.soulseek.download_dir = clean.clone());
    refresh(app);
    if clean.is_empty() {
        app.soulseek.borrow_mut().dir_synced = None;
        return;
    }
    push_dir(app);
}

/// The folder chooser of the download folder.
pub(crate) fn pick_download_dir(app: &App) {
    let Some(dir) = rfd::FileDialog::new()
        .set_title(od_i18n::tr("Choose the download folder"))
        .pick_folder()
    else {
        return;
    };
    set_download_dir(app, &dir.display().to_string());
}

/// Tells the daemon the folder the settings ask for when it differs.
fn sync_folder(app: &App) {
    let want = folder_setting(app);
    if want.is_empty() {
        return;
    }
    let rt = app.soulseek.borrow();
    if rt.directory == want || rt.dir_synced.as_deref() == Some(want.as_str()) {
        return;
    }
    drop(rt);
    push_dir(app);
}

/// Sends the folder to the daemon.
fn push_dir(app: &App) {
    let socket = socket(app);
    let dir = folder_setting(app);
    let tx = app.soulseek.borrow().tx.clone();
    if let Err(e) = spawn("od-soulseek-dir", move || {
        let answer = dir.clone();
        let result = Client::from_setting(&socket)
            .set_download_dir(&dir)
            .map(|_| answer)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Dir(result));
    }) {
        fail(app, e.to_string());
    }
}

/// The quick filter ("flac" or "kbps").
fn set_filter(app: &App, which: &str, on: bool) {
    {
        let mut rt = app.soulseek.borrow_mut();
        match which {
            "flac" => rt.filter.flac = on,
            "kbps" => rt.filter.kbps320 = on,
            _ => return,
        }
    }
    refresh(app);
}

/// A click on a result line selects it.
fn select_row(app: &App, row: i32) {
    let mut rt = app.soulseek.borrow_mut();
    let key = usize::try_from(row)
        .ok()
        .and_then(|i| rt.visible.get(i).copied())
        .and_then(|i| rt.hits.get(i))
        .map(|h| (h.username.clone(), h.file.name.clone()));
    rt.selected = key;
    drop(rt);
    refresh(app);
}

pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    ui.on_soulseek_search(handler!(app, |a| search(&a)));
    ui.on_soulseek_stop(handler!(app, |a| stop(&a)));
    ui.on_soulseek_pick_history(handler!(app, |a, q: SharedString| pick_history(
        &a,
        q.as_str()
    )));
    ui.on_soulseek_sort(handler!(app, |a, column: SharedString| sort_by(
        &a,
        column.as_str()
    )));
    ui.on_soulseek_set_filter(handler!(
        app,
        |a, which: SharedString, on: bool| set_filter(&a, which.as_str(), on)
    ));
    ui.on_soulseek_select_row(handler!(app, |a, row: i32| select_row(&a, row)));
    ui.on_soulseek_download(handler!(app, |a| download(&a)));
    ui.on_soulseek_cancel(handler!(app, |a, row: i32| cancel(&a, row)));
    ui.on_soulseek_clear(handler!(app, |a, row: i32| clear(&a, row)));
    ui.on_soulseek_clear_completed(handler!(app, |a| clear_completed(&a)));
    ui.on_soulseek_clear_all(handler!(app, |a| clear_all(&a)));
}

/// The app is open: count it as a client of the daemon, so the soulseek-rs
/// window does not stop the daemon while this app runs (even if the daemon
/// is only started later, from soulseek-rs).
pub(crate) fn opened_app(app: &App) {
    let client = Client::from_setting(&socket(app));
    od_soulseek::register_client(client.socket());
}

/// The app is closing: stop counting it as a client of the daemon and, when
/// no other client (the soulseek-rs window) is left, stop the daemon, whatever
/// it is transferring. It starts again when a client opens.
pub(crate) fn shutdown(app: &App) {
    let client = Client::from_setting(&socket(app));
    if od_soulseek::leave_daemon(client.socket()) {
        let _ = client.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> DaemonStatus {
        DaemonStatus {
            username: "gsus".into(),
            ..Default::default()
        }
    }

    fn remote(name: &str, bitrate: Option<u64>) -> RemoteFile {
        let mut attribs = std::collections::BTreeMap::new();
        if let Some(k) = bitrate {
            attribs.insert("0".to_string(), k);
        }
        RemoteFile {
            name: name.to_string(),
            size: 42_000_000,
            attribs,
        }
    }

    #[test]
    fn texts_have_german() {
        for s in [
            "Another program logged in with this Soulseek account; restart soulseek-rs daemon.",
            "The Soulseek server connection dropped; the daemon reconnects by itself.",
            "The daemon is not logged in.",
            "Not checked yet.",
            "Asking the soulseek-rs daemon…",
            "Connected as {} · soulseek-rs {}",
            "Type what you are looking for and press SEARCH.",
            "Type what you are looking for first.",
            "Connect to the soulseek-rs daemon first.",
            "Searching… {} files from {} peers",
            "Nothing answered this search.",
            "{} of {} files match the filter",
            "{} files from {} peers",
            "FREE",
            "QUEUE",
            "Select a file to download first.",
            "The app cannot import this format.",
            "The peer did not send it in time.",
            "The daemon reported a state this app does not know.",
            "QUEUED",
            "QUEUED · POSITION {}",
            "{} % · {}/s",
            "PAUSED · {} %",
            "DONE",
            "CANCELLED",
            "FAILED · {}",
            "Downloads go to {}",
            "Could not set the download folder: {}",
            "Choose the download folder",
            "soulseek-rs is not installed (looked in PATH and ~/.cargo/bin).",
            "Search stopped.",
        ] {
            assert!(od_i18n::has_german(s), "no German for {s:?}");
            assert!(od_i18n::has_spanish(s), "no Spanish for {s:?}");
        }
    }

    #[test]
    fn a_lost_session_is_not_ready() {
        let mut s = status();
        assert_eq!(unusable(&s), None);
        s.session_loss = Some("displaced".into());
        assert!(unusable(&s).is_some());
        s.session_loss = Some("disconnected".into());
        assert!(unusable(&s).is_some());
        s.session_loss = None;
        s.username.clear();
        assert!(unusable(&s).is_some(), "not logged in");
    }

    #[test]
    fn the_state_names_the_colour() {
        assert_eq!(view(&Phase::Unknown).0, "unknown");
        assert_eq!(view(&Phase::Checking).0, "checking");
        let ready = Phase::Ready {
            username: "gsus".into(),
            version: "19.1.0".into(),
        };
        assert_eq!(view(&ready).0, "ready");
        assert!(view(&ready).1.contains("gsus"));
        assert_eq!(view(&Phase::Failed("no daemon".into())).0, "failed");
    }

    #[test]
    fn files_read_as_artist_and_title() {
        let h = hit(
            "peer",
            1,
            1000,
            &remote("House\\A\\Frink - Summa (Original Mix).flac", Some(1411)),
        )
        .unwrap();
        assert_eq!(h.artist, "Frink");
        assert_eq!(h.title, "Summa (Original Mix)");
        assert_eq!(h.format, "FLAC");
        assert!(!h.unsupported);
        assert_eq!(h.quality(), "1411k");
        assert_eq!(h.slots, 1);
        assert_eq!(h.speed, 1000);

        // No "Artist - Title": the whole name is the title.
        let h = hit("peer", 0, 0, &remote("02 Flutes Of Luv.mp3", None)).unwrap();
        assert_eq!(h.artist, "");
        assert_eq!(h.title, "02 Flutes Of Luv");
        assert_eq!(h.quality(), "VBR");

        // Audio the app cannot decode still shows, marked.
        let h = hit("peer", 0, 0, &remote("x/old.wma", Some(192))).unwrap();
        assert!(h.unsupported);
        // Not audio at all: no line.
        assert!(hit("peer", 0, 0, &remote("x/info.txt", None)).is_none());
        assert!(hit("peer", 0, 0, &remote("x/cover.jpg", None)).is_none());
    }

    #[test]
    fn the_filter_keeps_flac_and_320() {
        let flac = hit("p", 1, 0, &remote("a/b.flac", None)).unwrap();
        let mp3 = hit("p", 1, 0, &remote("a/b.mp3", Some(320))).unwrap();
        let low = hit("p", 1, 0, &remote("a/b.mp3", Some(192))).unwrap();
        let unk = hit("p", 1, 0, &remote("a/b.mp3", None)).unwrap();
        assert!(flac.passes(Filter::default()) && mp3.passes(Filter::default()));
        let flac_only = Filter {
            flac: true,
            ..Default::default()
        };
        assert!(flac.passes(flac_only) && !mp3.passes(flac_only));
        let kbps = Filter {
            kbps320: true,
            ..Default::default()
        };
        assert!(flac.passes(kbps), "lossless always passes");
        assert!(mp3.passes(kbps));
        assert!(!low.passes(kbps));
        assert!(!unk.passes(kbps), "an unknown bitrate is not 320");
    }

    #[test]
    fn the_search_line_counts_what_is_shown() {
        let mut rt = Runtime::default();
        assert!(search_text(&rt).contains("SEARCH"));
        rt.search = Search::Collecting {
            query: "q".into(),
            until: Instant::now(),
            generation: 1,
        };
        rt.hits
            .push(hit("p", 1, 0, &remote("a/flac.flac", None)).unwrap());
        rt.hits
            .push(hit("p", 1, 0, &remote("a/low.mp3", Some(192))).unwrap());
        rt.peers.insert("p".into());
        assert!(search_text(&rt).contains('2'));
        rt.search = Search::Done {
            query: "q".into(),
            generation: 1,
        };
        assert!(search_text(&rt).contains('2'));
        rt.filter.kbps320 = true;
        assert!(search_text(&rt).contains('1'));
        rt.error = "boom".into();
        assert_eq!(search_text(&rt), "boom");
    }

    #[test]
    fn a_finished_download_is_in_the_download_folder_under_its_file_name() {
        assert_eq!(
            downloaded_path("/m/Soulseek", "H:\\Top 100\\Techno\\A - B.mp3"),
            Some(PathBuf::from("/m/Soulseek/A - B.mp3"))
        );
        assert_eq!(downloaded_path("/m/Soulseek/", "x/y.flac"), Some(PathBuf::from("/m/Soulseek/y.flac")));
        assert_eq!(downloaded_path("", "y.flac"), None);
    }

    #[test]
    fn a_transfer_the_daemon_forgot_leaves_the_list() {
        let mut mine = HashSet::new();
        let mut transfers = vec![
            Transfer {
                username: "p".into(),
                filename: "a".into(),
                title: "a".into(),
                size: 1,
                directory: "/d".into(),
                state: TransferState::Queued(None),
                listed: true,
            },
            Transfer {
                username: "p".into(),
                filename: "b".into(),
                title: "b".into(),
                size: 1,
                directory: "/d".into(),
                state: TransferState::Running {
                    bytes: 1,
                    total: 2,
                    speed: 0,
                },
                listed: false,
            },
            Transfer {
                username: "p".into(),
                filename: "c".into(),
                title: "c".into(),
                size: 1,
                directory: "/d".into(),
                state: TransferState::Done,
                listed: true,
            },
        ];
        mine.insert(("p".into(), "a".into()));
        mine.insert(("p".into(), "b".into()));
        // The daemon lists none of them: "a" (listed before) goes, "b" (never
        // listed, still starting) stays, "c" (done) stays.
        assert!(prune_gone(&mut transfers, &mut mine, &HashSet::new()));
        let names: Vec<&str> = transfers.iter().map(|t| t.filename.as_str()).collect();
        assert_eq!(names, vec!["b", "c"]);
        assert!(!mine.contains(&("p".to_string(), "a".to_string())));
        assert!(mine.contains(&("p".to_string(), "b".to_string())));
        // Nothing else to drop: quiet.
        assert!(!prune_gone(&mut transfers, &mut mine, &HashSet::new()));
    }

    #[test]
    fn transfers_read_their_state() {
        assert_eq!(
            transfer_state(&DownloadStatus::Queued, Some(4)),
            TransferState::Queued(Some(4))
        );
        assert_eq!(
            transfer_state(
                &DownloadStatus::InProgress {
                    bytes_downloaded: 5,
                    total_bytes: 10,
                    speed_bytes_per_sec: 100,
                },
                None
            ),
            TransferState::Running {
                bytes: 5,
                total: 10,
                speed: 100
            }
        );
        assert_eq!(
            transfer_state(
                &DownloadStatus::Completed {
                    bytes_downloaded: 10
                },
                None
            ),
            TransferState::Done
        );
        assert!(matches!(
            transfer_state(
                &DownloadStatus::Failed {
                    reason: "gone".into()
                },
                None
            ),
            TransferState::Failed(_)
        ));
        let t = Transfer {
            username: "p".into(),
            filename: "a/b.flac".into(),
            title: "b".into(),
            size: 10,
            directory: "/d".into(),
            state: TransferState::Running {
                bytes: 5,
                total: 10,
                speed: 1024,
            },
            listed: true,
        };
        let row = transfer_row(&t);
        assert_eq!(row.state, "running");
        assert!((row.progress - 0.5).abs() < 0.001);
        assert!(row.detail.contains("50 %"));
    }

    #[test]
    fn history_keeps_the_newest_unique_queries() {
        let mut h = Vec::new();
        crate::settings::remember_soulseek_search(&mut h, "  bicep glue  ");
        crate::settings::remember_soulseek_search(&mut h, "andre");
        crate::settings::remember_soulseek_search(&mut h, "bicep glue");
        assert_eq!(h, vec!["bicep glue", "andre"]);
        crate::settings::remember_soulseek_search(&mut h, "   ");
        assert_eq!(h, vec!["bicep glue", "andre"]);
        for i in 0..25 {
            crate::settings::remember_soulseek_search(&mut h, &format!("q{i}"));
        }
        assert_eq!(h.len(), crate::settings::SOULSEEK_HISTORY);
        assert_eq!(h[0], "q24");
        assert_eq!(h[19], "q5");
    }

    #[test]
    fn stored_history_is_cleaned_without_reversing() {
        let mut h = vec!["  a  ".into(), "".into(), "a".into(), "b".into()];
        crate::settings::clean_soulseek_history(&mut h);
        assert_eq!(h, vec!["a", "b"]);
        let mut long: Vec<String> = (0..25).map(|i| format!("q{i}")).collect();
        crate::settings::clean_soulseek_history(&mut long);
        assert_eq!(long.len(), crate::settings::SOULSEEK_HISTORY);
        assert_eq!(long[0], "q0");
    }

    #[test]
    fn history_survives_a_settings_round_trip() {
        let mut s = crate::settings::Settings::default();
        s.soulseek.recent_searches = vec!["bicep glue".into(), "andre".into()];
        let back = crate::settings::Settings::from_json(&s.to_json());
        assert_eq!(back.soulseek.recent_searches, s.soulseek.recent_searches);
    }

    #[test]
    fn stop_keeps_the_hits_and_frees_search() {
        let mut rt = Runtime::default();
        rt.search = Search::Collecting {
            query: "q".into(),
            until: Instant::now() + WINDOW,
            generation: 1,
        };
        rt.hits
            .push(hit("p", 1, 0, &remote("a/flac.flac", None)).unwrap());
        assert!(stop_collecting(&mut rt));
        assert!(matches!(rt.search, Search::Done { generation: 1, .. }));
        assert_eq!(rt.hits.len(), 1);
        assert_eq!(rt.note, "Search stopped.");
        assert!(search_text(&rt).contains("Search stopped."));
        assert!(!matches!(rt.search, Search::Collecting { .. }));
        assert!(!stop_collecting(&mut rt), "already stopped");
    }

    #[test]
    fn a_late_answer_of_a_stopped_search_is_dropped_after_a_new_one() {
        let stopped = Search::Done {
            query: "q".into(),
            generation: 1,
        };
        assert!(results_ours(&stopped, "q", 1));
        let next = Search::Collecting {
            query: "q".into(),
            until: Instant::now(),
            generation: 2,
        };
        assert!(
            !results_ours(&next, "q", 1),
            "same query, previous generation"
        );
        assert!(results_ours(&next, "q", 2));
        assert!(!results_ours(&Search::Idle, "q", 2));
    }

    #[test]
    fn slot_sort_puts_free_files_first() {
        let hits = vec![
            hit("qpeer", 0, 0, &remote("a/queued.flac", None)).unwrap(),
            hit("fpeer", 2, 0, &remote("a/free.flac", None)).unwrap(),
            hit("one", 1, 0, &remote("a/one.flac", None)).unwrap(),
        ];
        let mut visible = vec![0, 1, 2];
        sort_visible(&hits, &mut visible, "slot", true);
        let slots: Vec<u8> = visible.iter().map(|&i| hits[i].slots).collect();
        assert_eq!(slots, vec![2, 1, 0]);
        sort_visible(&hits, &mut visible, "slot", false);
        let slots: Vec<u8> = visible.iter().map(|&i| hits[i].slots).collect();
        assert_eq!(slots, vec![0, 1, 2]);
    }

    #[test]
    fn bitrate_and_size_sort_as_numbers() {
        let mut low = hit("p", 1, 0, &remote("a/low.mp3", Some(192))).unwrap();
        let mut high = hit("p", 1, 0, &remote("a/high.flac", Some(1411))).unwrap();
        let mut vbr = hit("p", 1, 0, &remote("a/vbr.mp3", None)).unwrap();
        low.file.size = 9_000_000;
        high.file.size = 40_000_000;
        vbr.file.size = 15_000_000;
        let hits = vec![low, high, vbr];
        let mut visible = vec![0, 1, 2];
        sort_visible(&hits, &mut visible, "bitrate", true);
        let rates: Vec<u32> = visible
            .iter()
            .map(|&i| hits[i].file.bitrate_kbps().unwrap_or(0))
            .collect();
        assert_eq!(rates, vec![1411, 192, 0]);
        sort_visible(&hits, &mut visible, "size", true);
        let sizes: Vec<u64> = visible.iter().map(|&i| hits[i].file.size).collect();
        assert_eq!(sizes, vec![40_000_000, 15_000_000, 9_000_000]);
        sort_visible(&hits, &mut visible, "title", false);
        let titles: Vec<&str> = visible.iter().map(|&i| hits[i].title.as_str()).collect();
        assert_eq!(titles, vec!["high", "low", "vbr"]);
    }
}
