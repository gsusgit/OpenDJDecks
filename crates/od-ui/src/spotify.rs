//! Spotify: his own library, read to find the music in Soulseek.
//!
//! Like Beatport, nothing plays here and nothing is downloaded: Liked Songs,
//! the saved albums and the playlists are listed through the Web API, and a
//! track's button writes its search in Soulseek's field — he presses SEARCH
//! there and picks the file himself.
//!
//! The session: a browser sign-in (PKCE, no secret) against the DJ's own app,
//! whose Client ID lives in the settings. The tokens are kept in a private
//! file in the data folder (`spotify/credentials.json`, mode 0600), never in
//! the library.

use crate::app::{App, handler};
use crossbeam_channel::{Receiver, Sender};
use od_spotify::{Album, Client, Credentials, Error, Login, Playlist, Tokens, Track};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the sign-in waits for the browser.
const LOGIN_WAIT: Duration = Duration::from_secs(300);

/// The tree's fixed nodes; an album or a playlist is its base plus its place.
pub(crate) const LIKED: i32 = 0;
pub(crate) const ALBUMS: i32 = 1;
pub(crate) const PLAYLISTS: i32 = 2;
const ALBUM_BASE: i32 = 1_000_000;
const PLAYLIST_BASE: i32 = 2_000_000;

/// Where the session stands.
pub(crate) enum Phase {
    SignedOut,
    /// A sign-in or a renewal is in the air.
    Working,
    SignedIn { account: String },
    Failed(String),
}

/// A list whose tracks can be shown.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Liked,
    Album(String),
    Playlist(String),
}

#[derive(Clone, Debug)]
enum Want {
    /// The playlists and the saved albums, for the tree.
    Library,
    /// A list's tracks, with the name the page title shows.
    Tracks(Source, String),
}

enum Fetched {
    Library {
        playlists: Vec<Playlist>,
        albums: Vec<Album>,
    },
    Tracks(Vec<Track>),
}

enum Msg {
    SignedIn {
        generation: u64,
        account: String,
        tokens: Tokens,
    },
    Failed {
        generation: u64,
        why: String,
        /// The refresh token is no good: the stored session goes.
        dead: bool,
    },
    Fetched {
        generation: u64,
        want: Want,
        fetched: Fetched,
    },
    FetchFailed {
        generation: u64,
        why: String,
    },
    /// The access token was refused: renew it and ask again, once.
    Expired { generation: u64, want: Want },
}

pub(crate) struct Runtime {
    pub(crate) phase: Phase,
    /// The access token in memory and when it stops working.
    access: Option<(String, Instant)>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    playlists: Vec<Playlist>,
    albums: Vec<Album>,
    library_loaded: bool,
    albums_open: bool,
    playlists_open: bool,
    /// The tree node on screen (-1: none).
    node: i32,
    /// The list on screen and its title.
    open: Option<Source>,
    title: String,
    /// Lists already read this session, so going back is instant.
    cache: HashMap<Source, Vec<Track>>,
    tracks: Vec<Track>,
    /// Filter of the albums and playlists in the tree.
    tree_query: String,
    /// Filter of the tracks of the list on screen.
    track_query: String,
    /// Screen row → index in `tracks` (the filter hides the rest).
    shown: Vec<usize>,
    busy: bool,
    /// The line under the title: how many, what is loading, or what failed.
    line: String,
    selected: i32,
    pub(crate) rows: crate::models::Rows<crate::SpotifyRow>,
    /// Fetches waiting for the session to be renewed.
    waiting: Vec<Want>,
    /// A refused token was renewed once already for the fetch in the air.
    retried: bool,
    /// Bumped on every disconnect or new sign-in: answers of an older one are
    /// dropped.
    generation: u64,
    /// Stops a sign-in that is still waiting for the browser.
    stop: Option<Arc<AtomicBool>>,
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::SignedOut,
            access: None,
            tx,
            rx,
            playlists: Vec::new(),
            albums: Vec::new(),
            library_loaded: false,
            albums_open: false,
            playlists_open: false,
            node: -1,
            open: None,
            title: String::new(),
            cache: HashMap::new(),
            tracks: Vec::new(),
            tree_query: String::new(),
            track_query: String::new(),
            shown: Vec::new(),
            busy: false,
            line: String::new(),
            selected: -1,
            rows: crate::models::Rows::default(),
            waiting: Vec::new(),
            retried: false,
            generation: 0,
            stop: None,
        }
    }
}

/// What the Preferences page shows.
pub(crate) struct Prefs {
    /// `signed-in` · `working` · `signed-out` · `failed` (the colour).
    pub state: &'static str,
    pub text: String,
    pub client_id: String,
    pub busy: bool,
    pub signed_in: bool,
}

pub(crate) fn prefs(app: &App) -> Prefs {
    let client_id = app.state.borrow().settings.spotify.client_id.clone();
    let rt = app.spotify.borrow();
    let (state, text) = match &rt.phase {
        Phase::SignedOut => (
            "signed-out",
            if client_id.trim().is_empty() {
                od_i18n::tr("Not connected: paste your app's Client ID and press CONNECT.")
                    .to_string()
            } else {
                od_i18n::tr("Not connected: press CONNECT and allow it in the browser.")
                    .to_string()
            },
        ),
        Phase::Working => (
            "working",
            od_i18n::tr("Waiting for Spotify (finish in the browser)…").to_string(),
        ),
        Phase::SignedIn { account } => ("signed-in", od_i18n::trf("Connected as {}", &[account])),
        Phase::Failed(why) => ("failed", why.clone()),
    };
    Prefs {
        state,
        text,
        client_id,
        busy: matches!(rt.phase, Phase::Working),
        signed_in: matches!(rt.phase, Phase::SignedIn { .. }),
    }
}

fn credentials_path() -> std::path::PathBuf {
    Credentials::path(&od_library::data_dir())
}

fn client_id(app: &App) -> String {
    app.state.borrow().settings.spotify.client_id.trim().to_string()
}

/// The stored session, if it belongs to the Client ID in the settings.
fn stored(app: &App) -> Option<Credentials> {
    let id = client_id(app);
    Credentials::load(&credentials_path()).filter(|c| !id.is_empty() && c.client_id == id)
}

/// CONNECT: keeps the Client ID, opens the browser on Spotify's consent page
/// and waits, on a thread, for it to come back to the redirect.
pub(crate) fn connect(app: &App, text: &str) {
    if matches!(app.spotify.borrow().phase, Phase::Working) {
        return;
    }
    set_client_id(app, text);
    let id = client_id(app);
    let login = match Login::start(&id) {
        Ok(login) => login,
        Err(e) => return set_failed(app, e.to_string()),
    };
    if let Err(e) = od_spotify::open_in_browser(&login.url) {
        return set_failed(
            app,
            od_i18n::trf("Could not open the browser: {}", &[&e.to_string()]),
        );
    }
    let stop = Arc::new(AtomicBool::new(false));
    let generation = {
        let mut rt = app.spotify.borrow_mut();
        rt.generation += 1;
        rt.phase = Phase::Working;
        rt.access = None;
        rt.stop = Some(stop.clone());
        rt.generation
    };
    refresh(app);
    let tx = app.spotify.borrow().tx.clone();
    let spawned = spawn("od-spotify-sign-in", move || {
        let client = Client::new(&id);
        let answer = login
            .wait(LOGIN_WAIT, &stop)
            .and_then(|code| client.exchange(&code, login.verifier()))
            .and_then(|tokens| Ok((client.me(&tokens.access_token)?, tokens)));
        // The port is free again from here.
        drop(login);
        let _ = tx.send(match answer {
            Ok((account, tokens)) => Msg::SignedIn {
                generation,
                account: account.name,
                tokens,
            },
            Err(e) => Msg::Failed {
                generation,
                why: e.to_string(),
                dead: false,
            },
        });
    });
    if let Err(e) = spawned {
        set_failed(app, e.to_string());
    }
}

/// Picks up the stored session: its access token while it lasts, otherwise
/// a renewal on a thread. Safe to call when nothing is stored.
pub(crate) fn resume(app: &App) {
    renew(app, false);
}

fn renew(app: &App, force: bool) {
    if matches!(app.spotify.borrow().phase, Phase::Working) {
        return;
    }
    let Some(creds) = stored(app) else {
        return;
    };
    if !force {
        if let Some((token, left)) = creds.access_left() {
            let mut rt = app.spotify.borrow_mut();
            rt.access = Some((token, Instant::now() + left));
            rt.phase = Phase::SignedIn {
                account: creds.account.clone(),
            };
            drop(rt);
            refresh(app);
            return;
        }
    }
    let generation = {
        let mut rt = app.spotify.borrow_mut();
        rt.phase = Phase::Working;
        rt.access = None;
        rt.generation
    };
    refresh(app);
    let tx = app.spotify.borrow().tx.clone();
    let spawned = spawn("od-spotify-renew", move || {
        let client = Client::new(&creds.client_id);
        let answer = client
            .refresh(&creds.refresh_token)
            .and_then(|tokens| Ok((client.me(&tokens.access_token)?, tokens)));
        let _ = tx.send(match answer {
            Ok((account, tokens)) => Msg::SignedIn {
                generation,
                account: account.name,
                tokens,
            },
            Err(e) => Msg::Failed {
                generation,
                dead: matches!(e, Error::Unauthorized),
                why: e.to_string(),
            },
        });
    });
    if let Err(e) = spawned {
        set_failed(app, e.to_string());
    }
}

/// DISCONNECT: the stored session goes, a sign-in still waiting gives up, and
/// the page empties.
pub(crate) fn disconnect(app: &App) {
    if let Err(e) = Credentials::forget(&credentials_path()) {
        tracing::warn!(error = %e, "spotify: could not remove the stored session");
    }
    forget_session(app);
    refresh(app);
}

fn forget_session(app: &App) {
    let mut rt = app.spotify.borrow_mut();
    if let Some(stop) = rt.stop.take() {
        stop.store(true, Ordering::Relaxed);
    }
    rt.generation += 1;
    rt.phase = Phase::SignedOut;
    rt.access = None;
    rt.playlists.clear();
    rt.albums.clear();
    rt.library_loaded = false;
    rt.albums_open = false;
    rt.playlists_open = false;
    rt.node = -1;
    rt.open = None;
    rt.title.clear();
    rt.cache.clear();
    rt.tracks.clear();
    rt.tree_query.clear();
    rt.track_query.clear();
    rt.shown.clear();
    rt.busy = false;
    rt.line.clear();
    rt.selected = -1;
    rt.waiting.clear();
    rt.retried = false;
    drop(rt);
    app.ui.set_spotify_tree_query("".into());
    app.ui.set_spotify_query("".into());
}

/// The Client ID field. Another app's session cannot go on: it is forgotten.
pub(crate) fn set_client_id(app: &App, text: &str) {
    let clean = text.trim().to_string();
    if clean == client_id(app) {
        return;
    }
    app.state
        .borrow_mut()
        .change_settings(|s| s.spotify.client_id.clone_from(&clean));
    let path = credentials_path();
    if Credentials::load(&path).is_some_and(|c| c.client_id != clean) {
        let _ = Credentials::forget(&path);
    }
    forget_session(app);
    refresh(app);
}

/// The section was opened: the session is picked up and the tree read, the
/// first time only, so coming back from Soulseek leaves things as they were.
/// The first visit opens Liked Songs instead of unfolding the playlists.
pub(crate) fn opened(app: &App) {
    if matches!(app.spotify.borrow().phase, Phase::SignedOut | Phase::Failed(_)) {
        resume(app);
    }
    let open_liked = {
        let rt = app.spotify.borrow();
        rt.open.is_none() && matches!(rt.phase, Phase::SignedIn { .. } | Phase::Working)
    };
    if open_liked {
        select_node(app, LIKED);
    }
    let loaded = app.spotify.borrow().library_loaded;
    if loaded {
        if !open_liked {
            refresh(app);
        }
    } else {
        want(app, Want::Library);
    }
}

/// RELOAD: the tree and the list on screen are read again.
pub(crate) fn reload(app: &App) {
    let open = {
        let mut rt = app.spotify.borrow_mut();
        rt.cache.clear();
        rt.library_loaded = false;
        rt.open.clone().map(|s| (s, rt.title.clone()))
    };
    want(app, Want::Library);
    if let Some((source, title)) = open {
        want(app, Want::Tracks(source, title));
    }
}

/// A tree node was picked: a heading folds or unfolds (Liked Songs opens), a
/// list opens its tracks.
pub(crate) fn select_node(app: &App, id: i32) {
    if id == ALBUMS || id == PLAYLISTS {
        return toggle_node(app, id);
    }
    let picked = {
        let rt = app.spotify.borrow();
        if id == LIKED {
            Some((Source::Liked, od_i18n::tr("Liked Songs").to_string()))
        } else if (ALBUM_BASE..PLAYLIST_BASE).contains(&id) {
            rt.albums
                .get((id - ALBUM_BASE) as usize)
                .map(|a| (Source::Album(a.id.clone()), a.label()))
        } else if id >= PLAYLIST_BASE {
            rt.playlists
                .get((id - PLAYLIST_BASE) as usize)
                .map(|p| (Source::Playlist(p.id.clone()), p.name.clone()))
        } else {
            None
        }
    };
    let Some((source, title)) = picked else {
        return;
    };
    let cached = {
        let mut rt = app.spotify.borrow_mut();
        rt.node = id;
        rt.open = Some(source.clone());
        rt.title.clone_from(&title);
        rt.selected = -1;
        rt.track_query.clear();
        let cached = rt.cache.get(&source).cloned();
        rt.tracks = cached.clone().unwrap_or_default();
        if let Some(tracks) = &cached {
            rt.line = count_line(tracks.len());
        }
        cached.is_some()
    };
    app.ui.set_spotify_query("".into());
    if cached {
        refresh(app);
    } else {
        want(app, Want::Tracks(source, title));
    }
}

/// A heading's arrow: folds or unfolds it.
pub(crate) fn toggle_node(app: &App, id: i32) {
    {
        let mut rt = app.spotify.borrow_mut();
        match id {
            ALBUMS => rt.albums_open = !rt.albums_open,
            PLAYLISTS => rt.playlists_open = !rt.playlists_open,
            _ => return,
        }
    }
    refresh(app);
}

/// Filters the albums and the playlists of the tree. Liked Songs stays put.
pub(crate) fn filter_tree(app: &App, query: &str) {
    app.spotify.borrow_mut().tree_query = query.to_string();
    refresh(app);
}

/// Filters the tracks of the list on screen by title, artist or album.
pub(crate) fn filter_tracks(app: &App, query: &str) {
    {
        let mut rt = app.spotify.borrow_mut();
        rt.track_query = query.to_string();
        if !rt.busy {
            let shown = visible_count(&rt.tracks, &rt.track_query);
            rt.line = track_line(shown, rt.tracks.len(), &rt.track_query);
        }
    }
    refresh(app);
}

pub(crate) fn select_row(app: &App, index: i32) {
    if index < 0 {
        return;
    }
    let track = app.spotify.borrow().shown.get(index as usize).copied();
    let Some(track) = track else {
        return;
    };
    app.spotify.borrow_mut().selected = track as i32;
    refresh(app);
}

/// A line's own button: that row is selected and its search goes to Soulseek
/// written, with Soulseek's search on screen. Nothing is searched or
/// downloaded here.
pub(crate) fn handoff_row(app: &App, index: i32) {
    if index < 0 || app.spotify.borrow().shown.get(index as usize).is_none() {
        return;
    }
    select_row(app, index);
    handoff(app);
}

pub(crate) fn handoff(app: &App) {
    let what = {
        let rt = app.spotify.borrow();
        if rt.selected < 0 {
            return;
        }
        rt.tracks.get(rt.selected as usize).map(|t| t.search_text())
    };
    let Some(what) = what.filter(|w| !w.trim().is_empty()) else {
        return;
    };
    refresh(app);
    app.ui.set_soulseek_query(what.into());
    app.ui.set_soulseek_view("search".into());
    app.ui.invoke_select_section("soulseek".into());
    crate::soulseek::handed(app, "Spotify");
}

/// Drains the workers' answers; called from the engine's tick.
pub(crate) fn poll(app: &App) {
    let msgs: Vec<Msg> = app.spotify.borrow().rx.try_iter().collect();
    if msgs.is_empty() {
        return;
    }
    let current = app.spotify.borrow().generation;
    for msg in msgs {
        match msg {
            Msg::SignedIn {
                generation,
                account,
                tokens,
            } if generation == current => {
                let lifetime = tokens.lifetime();
                let creds = Credentials {
                    client_id: client_id(app),
                    refresh_token: tokens.refresh_token.clone(),
                    access_token: tokens.access_token.clone(),
                    expires_at: od_spotify::now_secs() + lifetime.as_secs(),
                    account: account.clone(),
                };
                if let Err(e) = creds.save(&credentials_path()) {
                    tracing::warn!(error = %e, "spotify: could not keep the session");
                }
                let mut rt = app.spotify.borrow_mut();
                rt.stop = None;
                rt.access = Some((tokens.access_token, Instant::now() + lifetime));
                rt.phase = Phase::SignedIn { account };
            }
            Msg::Failed { generation, why, dead } if generation == current => {
                if dead {
                    let _ = Credentials::forget(&credentials_path());
                }
                let mut rt = app.spotify.borrow_mut();
                rt.stop = None;
                rt.phase = Phase::Failed(why.clone());
                rt.access = None;
                rt.busy = false;
                rt.waiting.clear();
                rt.line = why;
            }
            Msg::Fetched {
                generation,
                want,
                fetched,
            } if generation == current => apply(app, want, fetched),
            Msg::FetchFailed { generation, why } if generation == current => {
                let mut rt = app.spotify.borrow_mut();
                rt.busy = false;
                rt.line = why;
            }
            Msg::Expired { generation, want } if generation == current => {
                let retried = app.spotify.borrow().retried;
                let mut rt = app.spotify.borrow_mut();
                if retried {
                    rt.busy = false;
                    rt.line = Error::Unauthorized.to_string();
                } else {
                    rt.retried = true;
                    rt.access = None;
                    rt.waiting.push(want);
                    drop(rt);
                    renew(app, true);
                }
            }
            // An answer for a session that is gone.
            _ => {}
        }
    }
    // The fetches that were waiting for the session go now.
    let waiting = std::mem::take(&mut app.spotify.borrow_mut().waiting);
    for want in waiting {
        if token(app).is_some() {
            fire(app, want);
        } else if matches!(app.spotify.borrow().phase, Phase::Working) {
            app.spotify.borrow_mut().waiting.push(want);
        }
    }
    refresh(app);
}

fn count_line(n: usize) -> String {
    if n == 0 {
        od_i18n::tr("This list is empty.").to_string()
    } else {
        od_i18n::trf("{} tracks", &[&n])
    }
}

fn track_line(shown: usize, total: usize, query: &str) -> String {
    if query.trim().is_empty() {
        count_line(total)
    } else if shown == 0 {
        od_i18n::tr("No tracks match.").to_string()
    } else {
        od_i18n::trf("{} of {} tracks", &[&shown, &total])
    }
}

/// Folded, literal: every query word is a part of the text. A wrong letter
/// does not match.
fn matches(query: &str, text: &str) -> bool {
    let q = crate::browser::fuzzy::fold(query.trim());
    if q.is_empty() {
        return true;
    }
    let hay = crate::browser::fuzzy::fold(text);
    q.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .all(|w| hay.contains(w))
}

fn track_matches(query: &str, track: &Track) -> bool {
    matches(
        query,
        &format!("{} {} {}", track.name, track.artists_line(), track.album),
    )
}

fn visible_count(tracks: &[Track], query: &str) -> usize {
    tracks.iter().filter(|t| track_matches(query, t)).count()
}

fn rebuild_shown(rt: &mut Runtime) {
    rt.shown = rt
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| track_matches(&rt.track_query, t))
        .map(|(i, _)| i)
        .collect();
    if rt.selected >= 0 && !rt.shown.contains(&(rt.selected as usize)) {
        rt.selected = -1;
    }
}

fn apply(app: &App, want: Want, fetched: Fetched) {
    let mut rt = app.spotify.borrow_mut();
    rt.busy = false;
    rt.retried = false;
    match (want, fetched) {
        (Want::Library, Fetched::Library { playlists, albums }) => {
            if rt.open.is_none() {
                rt.line = od_i18n::trf(
                    "{} playlists · {} albums",
                    &[&playlists.len(), &albums.len()],
                );
            }
            rt.playlists = playlists;
            rt.albums = albums;
            rt.library_loaded = true;
        }
        (Want::Tracks(source, _), Fetched::Tracks(tracks)) => {
            if rt.open.as_ref() == Some(&source) {
                let shown = visible_count(&tracks, &rt.track_query);
                rt.line = track_line(shown, tracks.len(), &rt.track_query);
                rt.tracks.clone_from(&tracks);
                rt.selected = -1;
            }
            rt.cache.insert(source, tracks);
        }
        _ => {}
    }
}

/// Asks for something, with the token in memory or once it is renewed.
fn want(app: &App, want: Want) {
    if token(app).is_some() {
        return fire(app, want);
    }
    if stored(app).is_none() && !matches!(app.spotify.borrow().phase, Phase::Working) {
        app.spotify.borrow_mut().line =
            od_i18n::tr("Connect from Preferences › Spotify to see your library.").to_string();
        refresh(app);
        return;
    }
    {
        let mut rt = app.spotify.borrow_mut();
        rt.waiting.push(want);
        rt.busy = true;
        rt.line = od_i18n::tr("Talking to Spotify…").to_string();
    }
    refresh(app);
    resume(app);
    // The stored access token was still good: no renewal to wait for.
    if token(app).is_some() {
        let waiting = std::mem::take(&mut app.spotify.borrow_mut().waiting);
        for w in waiting {
            fire(app, w);
        }
    }
}

/// Runs one fetch on a worker thread.
fn fire(app: &App, want: Want) {
    let Some(access) = token(app) else {
        app.spotify.borrow_mut().waiting.push(want);
        return;
    };
    let id = client_id(app);
    let (tx, generation) = {
        let mut rt = app.spotify.borrow_mut();
        rt.busy = true;
        rt.line = od_i18n::tr("Asking Spotify…").to_string();
        (rt.tx.clone(), rt.generation)
    };
    refresh(app);
    let spawned = spawn("od-spotify-fetch", move || {
        let client = Client::new(&id);
        let answer = match &want {
            Want::Library => client.playlists(&access).and_then(|playlists| {
                Ok(Fetched::Library {
                    playlists,
                    albums: client.albums(&access)?,
                })
            }),
            Want::Tracks(Source::Liked, _) => client.liked(&access).map(Fetched::Tracks),
            Want::Tracks(Source::Album(album), name) => {
                // The title reads "artist – album"; the column wants the album.
                let album_name = name.split_once(" – ").map_or(name.as_str(), |(_, n)| n).to_string();
                client
                    .album_tracks(&access, album, &album_name)
                    .map(Fetched::Tracks)
            }
            Want::Tracks(Source::Playlist(list), _) => {
                client.playlist_tracks(&access, list).map(Fetched::Tracks)
            }
        };
        let _ = tx.send(match answer {
            Ok(fetched) => Msg::Fetched { generation, want, fetched },
            Err(Error::Unauthorized) => Msg::Expired { generation, want },
            Err(e) => Msg::FetchFailed {
                generation,
                why: e.to_string(),
            },
        });
    });
    if let Err(e) = spawned {
        app.spotify.borrow_mut().line = e.to_string();
    }
}

/// A token that is still good for a while.
fn token(app: &App) -> Option<String> {
    let rt = app.spotify.borrow();
    let (token, until) = rt.access.as_ref()?;
    (Instant::now() + Duration::from_secs(30) < *until).then(|| token.clone())
}

fn set_failed(app: &App, why: String) {
    {
        let mut rt = app.spotify.borrow_mut();
        rt.phase = Phase::Failed(why.clone());
        rt.line = why;
        rt.busy = false;
    }
    refresh(app);
}

fn spawn(name: &'static str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(|_| ())
}

/// The tree: Liked Songs, then the albums and the playlists, each heading
/// with its lists under it while unfolded. A filter keeps the original ids,
/// so a click still opens the album or the playlist it names.
fn tree_rows(
    playlists: &[Playlist],
    albums: &[Album],
    albums_open: bool,
    playlists_open: bool,
    filter: &str,
) -> Vec<crate::SpotifyNode> {
    let node = |id: i32, name: String, kind: &str, depth: i32, count: u32, kids: bool, open: bool| {
        crate::SpotifyNode {
            id,
            name: name.into(),
            kind: kind.into(),
            depth,
            count: count as i32,
            has_children: kids,
            expanded: open,
        }
    };
    let filtering = !filter.trim().is_empty();
    let albums_shown: Vec<(usize, &Album)> = albums
        .iter()
        .enumerate()
        .filter(|(_, a)| matches(filter, &a.label()))
        .collect();
    let playlists_shown: Vec<(usize, &Playlist)> = playlists
        .iter()
        .enumerate()
        .filter(|(_, p)| matches(filter, &p.name))
        .collect();
    let albums_open = if filtering {
        !albums_shown.is_empty()
    } else {
        albums_open
    };
    let playlists_open = if filtering {
        !playlists_shown.is_empty()
    } else {
        playlists_open
    };
    let mut out = vec![node(
        LIKED,
        od_i18n::tr("Liked Songs").to_string(),
        "liked",
        0,
        0,
        false,
        false,
    )];
    out.push(node(
        ALBUMS,
        od_i18n::tr("Albums").to_string(),
        "albums",
        0,
        if filtering {
            albums_shown.len() as u32
        } else {
            albums.len() as u32
        },
        if filtering {
            !albums_shown.is_empty()
        } else {
            !albums.is_empty()
        },
        albums_open,
    ));
    if albums_open {
        for (i, a) in albums_shown {
            out.push(node(ALBUM_BASE + i as i32, a.label(), "album", 1, a.total, false, false));
        }
    }
    out.push(node(
        PLAYLISTS,
        od_i18n::tr("Playlists").to_string(),
        "playlists",
        0,
        if filtering {
            playlists_shown.len() as u32
        } else {
            playlists.len() as u32
        },
        if filtering {
            !playlists_shown.is_empty()
        } else {
            !playlists.is_empty()
        },
        playlists_open,
    ));
    if playlists_open {
        for (i, p) in playlists_shown {
            out.push(node(
                PLAYLIST_BASE + i as i32,
                p.name.clone(),
                "playlist",
                1,
                p.total,
                false,
                false,
            ));
        }
    }
    out
}

/// The page's and the tree's controls.
pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    ui.on_spotify_select_node(handler!(app, |a, id: i32| select_node(&a, id)));
    ui.on_spotify_toggle_node(handler!(app, |a, id: i32| toggle_node(&a, id)));
    ui.on_spotify_select_row(handler!(app, |a, row: i32| select_row(&a, row)));
    ui.on_spotify_handoff(handler!(app, |a, row: i32| handoff_row(&a, row)));
    ui.on_spotify_reload(handler!(app, |a| reload(&a)));
    ui.on_spotify_filter_tree(handler!(app, |a, q: slint::SharedString| filter_tree(&a, q.as_str())));
    ui.on_spotify_filter(handler!(app, |a, q: slint::SharedString| filter_tracks(&a, q.as_str())));
}

/// Pushes the tree, the lines and the page's state into the window.
fn refresh(app: &App) {
    crate::preferences::refresh_spotify(app);
    rebuild_shown(&mut app.spotify.borrow_mut());
    let rt = app.spotify.borrow();
    let lines: Vec<crate::SpotifyRow> = rt
        .shown
        .iter()
        .map(|&i| {
            let t = &rt.tracks[i];
            crate::SpotifyRow {
                title: t.name.clone().into(),
                artist: t.artists_line().into(),
                album: t.album.clone().into(),
                length: t.length().into(),
                search: t.search_text().into(),
                selected: rt.selected == i as i32,
            }
        })
        .collect();
    rt.rows.sync_eq(lines);
    let tree = tree_rows(
        &rt.playlists,
        &rt.albums,
        rt.albums_open,
        rt.playlists_open,
        &rt.tree_query,
    );
    let (node, title, line, busy, signed_in) = (
        rt.node,
        rt.title.clone(),
        rt.line.clone(),
        rt.busy,
        matches!(rt.phase, Phase::SignedIn { .. }),
    );
    drop(rt);
    let ui = &app.ui;
    ui.set_spotify_tree(crate::models::model(tree));
    ui.set_spotify_node(node);
    ui.set_spotify_title(title.into());
    ui.set_spotify_line(line.into());
    ui.set_spotify_busy(busy);
    ui.set_spotify_signed_in(signed_in);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists() -> (Vec<Playlist>, Vec<Album>) {
        (
            vec![
                Playlist { id: "p1".into(), name: "Warm up".into(), owner: "me".into(), total: 12 },
                Playlist { id: "p2".into(), name: "Peak".into(), owner: "me".into(), total: 40 },
            ],
            vec![Album {
                id: "a1".into(),
                name: "Unexpected".into(),
                artists: "Laurent Garnier".into(),
                year: "1997".into(),
                total: 11,
            }],
        )
    }

    #[test]
    fn the_tree_folds_its_headings() {
        let (playlists, albums) = lists();
        let ids = |rows: Vec<crate::SpotifyNode>| rows.iter().map(|n| n.id).collect::<Vec<_>>();
        // Albums and playlists folded: how the section starts.
        let rows = tree_rows(&playlists, &albums, false, false, "");
        assert_eq!(ids(rows.clone()), [LIKED, ALBUMS, PLAYLISTS]);
        assert_eq!(rows[1].count, 1);
        assert!(rows[1].has_children && !rows[1].expanded);
        assert!(rows[2].has_children && !rows[2].expanded);
        // Playlists open: they sit under the heading.
        let rows = tree_rows(&playlists, &albums, false, true, "");
        assert_eq!(ids(rows.clone()), [LIKED, ALBUMS, PLAYLISTS, PLAYLIST_BASE, PLAYLIST_BASE + 1]);
        assert_eq!(rows[3].name, "Warm up");
        assert_eq!(rows[3].depth, 1);
        // Both open: the album sits under its heading.
        let rows = tree_rows(&playlists, &albums, true, true, "");
        assert_eq!(rows[2].id, ALBUM_BASE);
        assert_eq!(rows[2].name, "Laurent Garnier – Unexpected");
        // Both folded, and an empty library: only the three headings.
        assert_eq!(ids(tree_rows(&playlists, &albums, false, false, "")), [LIKED, ALBUMS, PLAYLISTS]);
        let empty = tree_rows(&[], &[], true, true, "");
        assert_eq!(empty.len(), 3);
        assert!(!empty[2].has_children);
    }

    #[test]
    fn the_tree_filter_keeps_the_original_ids() {
        let (playlists, albums) = lists();
        // "Peak" is the second playlist: its id stays PLAYLIST_BASE + 1.
        let rows = tree_rows(&playlists, &albums, false, false, "peak");
        let ids: Vec<i32> = rows.iter().map(|n| n.id).collect();
        assert_eq!(ids, [LIKED, ALBUMS, PLAYLISTS, PLAYLIST_BASE + 1]);
        assert_eq!(rows[2].count, 1);
        assert!(rows[2].expanded);
        assert_eq!(rows[3].name, "Peak");
        // An album match opens that heading and keeps the album id.
        let rows = tree_rows(&playlists, &albums, false, false, "garnier");
        assert_eq!(rows[1].id, ALBUMS);
        assert!(rows[1].expanded);
        assert_eq!(rows[2].id, ALBUM_BASE);
        assert_eq!(rows[2].name, "Laurent Garnier – Unexpected");
        // A wrong letter matches nothing under the headings.
        let rows = tree_rows(&playlists, &albums, true, true, "peek");
        assert_eq!(rows.iter().map(|n| n.id).collect::<Vec<_>>(), [LIKED, ALBUMS, PLAYLISTS]);
        assert!(!rows[2].has_children);
    }

    #[test]
    fn the_track_filter_is_literal() {
        let t = Track {
            name: "Kink".into(),
            artists: vec!["Surgeon".into()],
            album: "Basictonal".into(),
            ..Default::default()
        };
        assert!(track_matches("kink", &t));
        assert!(track_matches("surgeon basic", &t));
        assert!(!track_matches("wink", &t));
        assert!(!track_matches("kinq", &t));
    }

    #[test]
    fn the_handoff_writes_artist_title_and_mix() {
        let t = Track {
            name: "Apricots - Extended Mix".into(),
            artists: vec!["Bicep".into()],
            ..Default::default()
        };
        assert_eq!(t.search_text(), "Bicep - Apricots (Extended Mix)");
    }
}
