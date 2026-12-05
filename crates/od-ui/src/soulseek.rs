//! Soulseek: search the network through the local `soulseek-rs` daemon and
//! download what you pick. Manual only: nothing searches or downloads by
//! itself (no chart, list or shop ever asks it to).
//!
//! The daemon holds the one Soulseek session this computer may have, so the
//! app never logs in itself; it asks the daemon over its Unix socket. This
//! step covers the connection and the search: a search collects answers for
//! a short window while peers reply, then its results stay on screen.
//! Downloads come in their own step.

use crate::app::{App, handler};
use crate::models::model;
use crossbeam_channel::{Receiver, Sender};
use od_core::AudioFormat;
use od_soulseek::{Client, DaemonStatus, RemoteFile};
use slint::SharedString;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a search keeps collecting answers.
const WINDOW: Duration = Duration::from_secs(15);
/// How often the daemon is asked for what has arrived.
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
    /// Collecting answers for `query` until `until`.
    Collecting { query: String, until: Instant },
    /// The window closed; the results stay on screen.
    Done { query: String },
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

/// A file a peer offered, or none when it is not audio at all.
fn hit(username: &str, slots: u8, file: &RemoteFile) -> Option<Hit> {
    let base = file.basename();
    let ext = Path::new(base)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base).trim();
    let (artist, title) = match stem.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => {
            (a.trim().to_string(), t.trim().to_string())
        }
        _ => (String::new(), stem.to_string()),
    };
    Some(Hit {
        username: username.to_string(),
        slots,
        file: file.clone(),
        artist,
        title,
        format: ext.to_ascii_uppercase(),
        unsupported: AudioFormat::from_path(Path::new(base)).is_none(),
    })
}

/// What the daemon answered on its thread.
enum Msg {
    Status(Result<DaemonStatus, String>),
    Started {
        query: String,
        result: Result<(), String>,
    },
    Results {
        query: String,
        result: Result<Vec<od_soulseek::PeerResults>, String>,
    },
}

pub(crate) struct Runtime {
    pub phase: Phase,
    pub search: Search,
    /// Every file found for the search, in arrival order.
    pub hits: Vec<Hit>,
    /// Peers that have answered it.
    pub peers: HashSet<String>,
    pub filter: Filter,
    /// (peer, remote name) of the selected line.
    pub selected: Option<(String, String)>,
    /// The lines on screen, as indices into `hits` (a click maps through it).
    pub visible: Vec<usize>,
    /// Why the last search failed.
    pub error: String,
    /// Files already taken, so a poll adds only what is new.
    seen: HashSet<(String, String)>,
    /// When the daemon was last asked for results.
    polled: Option<Instant>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::Unknown,
            search: Search::Idle,
            hits: Vec::new(),
            peers: HashSet::new(),
            filter: Filter::default(),
            selected: None,
            visible: Vec::new(),
            error: String::new(),
            seen: HashSet::new(),
            polled: None,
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

/// The search's line under the field (pure).
pub(crate) fn search_text(rt: &Runtime) -> String {
    if !rt.error.is_empty() {
        return rt.error.clone();
    }
    match &rt.search {
        Search::Idle => od_i18n::tr("Type what you are looking for and press SEARCH.").to_string(),
        Search::Collecting { .. } => od_i18n::trf(
            "Searching… {} files from {} peers",
            &[&rt.hits.len(), &rt.peers.len()],
        ),
        Search::Done { .. } => {
            let shown = rt.hits.iter().filter(|h| h.passes(rt.filter)).count();
            if rt.hits.is_empty() {
                od_i18n::tr("Nothing answered this search.").to_string()
            } else if shown < rt.hits.len() {
                od_i18n::trf("{} of {} files match the filter", &[&shown, &rt.hits.len()])
            } else {
                od_i18n::trf("{} files from {} peers", &[&rt.hits.len(), &rt.peers.len()])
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

/// Asks the daemon on a thread of its own (a dead socket must not block the
/// window).
pub(crate) fn check(app: &App) {
    if matches!(app.soulseek.borrow().phase, Phase::Checking) {
        return;
    }
    app.soulseek.borrow_mut().phase = Phase::Checking;
    refresh(app);
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    let spawned = spawn("od-soulseek", move || {
        let answer = Client::from_setting(&socket)
            .status()
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Status(answer));
    });
    if let Err(e) = spawned {
        app.soulseek.borrow_mut().phase = Phase::Failed(e.to_string());
        refresh(app);
    }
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
    {
        let mut rt = app.soulseek.borrow_mut();
        rt.hits.clear();
        rt.peers.clear();
        rt.seen.clear();
        rt.selected = None;
        rt.visible.clear();
        rt.error.clear();
        rt.search = Search::Collecting {
            query: query.clone(),
            until: Instant::now() + WINDOW,
        };
        rt.polled = None;
    }
    let socket = socket(app);
    let tx = app.soulseek.borrow().tx.clone();
    if let Err(e) = spawn("od-soulseek-search", move || {
        let result = Client::from_setting(&socket)
            .start_search(&query)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Started { query, result });
    }) {
        fail(app, e.to_string());
        return;
    }
    poll_results(app);
    refresh(app);
}

/// Asks the daemon for everything that has answered the collecting search.
fn poll_results(app: &App) {
    let (query, socket, tx) = {
        let rt = app.soulseek.borrow();
        let Search::Collecting { query, .. } = &rt.search else {
            return;
        };
        (query.clone(), socket(app), rt.tx.clone())
    };
    app.soulseek.borrow_mut().polled = Some(Instant::now());
    if let Err(e) = spawn("od-soulseek-results", move || {
        let result = Client::from_setting(&socket)
            .search_results(&query)
            .map(|r| r.results)
            .map_err(|e| e.to_string());
        let _ = tx.send(Msg::Results { query, result });
    }) {
        fail(app, e.to_string());
    }
}

/// Frame tick: the daemon's answers and the search window.
pub(crate) fn poll(app: &App) {
    let msgs: Vec<Msg> = app.soulseek.borrow().rx.try_iter().collect();
    let mut changed = false;
    for msg in msgs {
        changed |= apply(app, msg);
    }
    let mut fetch = false;
    {
        let mut rt = app.soulseek.borrow_mut();
        if let Search::Collecting { until, .. } = rt.search {
            if Instant::now() >= until {
                let query = match &rt.search {
                    Search::Collecting { query, .. } => query.clone(),
                    _ => String::new(),
                };
                rt.search = Search::Done { query };
                changed = true;
            } else if rt.polled.is_none_or(|t| t.elapsed() >= POLL) {
                fetch = true;
            }
        }
    }
    if fetch {
        poll_results(app);
    }
    if changed {
        refresh(app);
    }
}

/// Applies one answer; true when the screen changes.
fn apply(app: &App, msg: Msg) -> bool {
    match msg {
        Msg::Status(answer) => {
            let phase = match answer {
                Err(why) => Phase::Failed(why),
                Ok(status) => match unusable(&status) {
                    Some(why) => Phase::Failed(why),
                    None => Phase::Ready {
                        username: status.username,
                        version: status.daemon_version,
                    },
                },
            };
            app.soulseek.borrow_mut().phase = phase;
            true
        }
        Msg::Started { query, result } => {
            if let Some(why) = result.err() {
                fail(app, why);
                return true;
            }
            // An answer to a search that was replaced meanwhile is dropped.
            !matches!(&app.soulseek.borrow().search, Search::Collecting { query: q, .. } if *q == query)
        }
        Msg::Results { query, result } => {
            let mut rt = app.soulseek.borrow_mut();
            let ours = match &rt.search {
                Search::Collecting { query: q, .. } | Search::Done { query: q } => *q == query,
                Search::Idle => false,
            };
            if !ours {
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
                    if let Some(h) = hit(&peer.username, peer.slots, file) {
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
    }
}

/// Pushes the connection and the results into the tab.
pub(crate) fn refresh(app: &App) {
    let phase = app.soulseek.borrow().phase.clone();
    let (state, text) = view(&phase);
    app.ui.set_soulseek_state(state.into());
    app.ui.set_soulseek_text(text.into());
    app.ui.set_soulseek_busy(matches!(phase, Phase::Checking));
    app.ui.set_soulseek_socket(socket(app).into());
    app.ui
        .set_soulseek_default(od_soulseek::default_socket().display().to_string().into());

    let (rows, line, searching, flac, kbps) = {
        let mut rt = app.soulseek.borrow_mut();
        let selected = rt.selected.as_ref();
        let mut visible = Vec::new();
        let mut rows = Vec::new();
        for (i, h) in rt.hits.iter().enumerate() {
            if !h.passes(rt.filter) {
                continue;
            }
            visible.push(i);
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
                selected: selected.is_some_and(|(u, n)| u == &h.username && n == &h.file.name),
            });
        }
        rt.visible = visible;
        (
            rows,
            search_text(&rt),
            matches!(rt.search, Search::Collecting { .. }),
            rt.filter.flac,
            rt.filter.kbps320,
        )
    };
    app.ui.set_soulseek_rows(model(rows));
    app.ui.set_soulseek_search_text(line.into());
    app.ui.set_soulseek_searching(searching);
    app.ui.set_soulseek_flac(flac);
    app.ui.set_soulseek_kbps(kbps);
}

/// The tab was opened: show the state and ask the daemon again unless a
/// check is already in flight (the daemon may have been started meanwhile).
pub(crate) fn opened(app: &App) {
    refresh(app);
    let ask = !app.state.borrow().config.headless
        && !matches!(app.soulseek.borrow().phase, Phase::Checking);
    if ask {
        check(app);
    }
}

/// The socket field: stored, then the daemon is asked at the new address.
fn set_socket(app: &App, text: &str) {
    let clean = text.trim().to_string();
    app.state
        .borrow_mut()
        .change_settings(|s| s.soulseek.socket = clean.clone());
    app.soulseek.borrow_mut().phase = Phase::Unknown;
    refresh(app);
    if !app.state.borrow().config.headless {
        check(app);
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
    ui.on_soulseek_check(handler!(app, |a| check(&a)));
    ui.on_soulseek_set_socket(handler!(app, |a, t: SharedString| set_socket(
        &a,
        t.as_str()
    )));
    ui.on_soulseek_search(handler!(app, |a| search(&a)));
    ui.on_soulseek_set_filter(handler!(
        app,
        |a, which: SharedString, on: bool| set_filter(&a, which.as_str(), on)
    ));
    ui.on_soulseek_select_row(handler!(app, |a, row: i32| select_row(&a, row)));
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
        ] {
            assert!(od_i18n::has_german(s), "no German for {s:?}");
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
            &remote("House\\A\\Frink - Summa (Original Mix).flac", Some(1411)),
        )
        .unwrap();
        assert_eq!(h.artist, "Frink");
        assert_eq!(h.title, "Summa (Original Mix)");
        assert_eq!(h.format, "FLAC");
        assert!(!h.unsupported);
        assert_eq!(h.quality(), "1411k");
        assert_eq!(h.slots, 1);

        // No "Artist - Title": the whole name is the title.
        let h = hit("peer", 0, &remote("02 Flutes Of Luv.mp3", None)).unwrap();
        assert_eq!(h.artist, "");
        assert_eq!(h.title, "02 Flutes Of Luv");
        assert_eq!(h.quality(), "VBR");

        // Audio the app cannot decode still shows, marked.
        let h = hit("peer", 0, &remote("x/old.wma", Some(192))).unwrap();
        assert!(h.unsupported);
        // Not audio at all: no line.
        assert!(hit("peer", 0, &remote("x/info.txt", None)).is_none());
        assert!(hit("peer", 0, &remote("x/cover.jpg", None)).is_none());
    }

    #[test]
    fn the_filter_keeps_flac_and_320() {
        let flac = hit("p", 1, &remote("a/b.flac", None)).unwrap();
        let mp3 = hit("p", 1, &remote("a/b.mp3", Some(320))).unwrap();
        let low = hit("p", 1, &remote("a/b.mp3", Some(192))).unwrap();
        let unk = hit("p", 1, &remote("a/b.mp3", None)).unwrap();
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
        };
        rt.hits
            .push(hit("p", 1, &remote("a/flac.flac", None)).unwrap());
        rt.hits
            .push(hit("p", 1, &remote("a/low.mp3", Some(192))).unwrap());
        rt.peers.insert("p".into());
        assert!(search_text(&rt).contains("2"));
        rt.search = Search::Done { query: "q".into() };
        assert!(search_text(&rt).contains("2"));
        rt.filter.kbps320 = true;
        assert!(search_text(&rt).contains("1"));
        rt.error = "boom".into();
        assert_eq!(search_text(&rt), "boom");
    }
}
