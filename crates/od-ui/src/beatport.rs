//! Beatport: the catalogue's account and its page.
//!
//! The account (block `BP-01`): what is kept is the **refresh token**, in the
//! library meta next to the other settings, plus the account's name. The
//! password goes to Beatport once, on a worker thread, and is stored nowhere.
//! The access token lives in memory and is renewed from the refresh token when
//! it ages out — and Beatport rotates that refresh token on every use, so the
//! new one is stored every time.
//!
//! The page (`BP-02`): one list, four lenses. TOP 100 is the landing
//! list, CHARTS lists Beatport's charts, GENRES the genres it sells, and
//! TRACKS whatever came from opening a chart, a genre or a track search. A
//! search on CHARTS asks for charts, and a hit opens like any other chart.
//! Nothing here needs the `soulseek-rs` daemon: the catalogue is read over
//! HTTPS with the app's own TLS.

use crate::app::{App, handler};
use crossbeam_channel::{Receiver, Sender};
use od_beatport::{Chart, Client, Genre, Order, Playlist, Record, Tokens, Track};
use slint::{ModelRc, SharedString};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Where the sign-in stands.
pub(crate) enum Phase {
    /// No token stored: nothing to sign in with.
    SignedOut,
    /// A sign-in or a renewal is in the air.
    Working,
    SignedIn {
        account: String,
    },
    Failed(String),
}

/// What the list is showing.
#[derive(Clone, PartialEq)]
pub(crate) enum Lens {
    /// Beatport's global top hundred, the page's landing list.
    Top,
    Charts,
    Genres,
    /// The DJ's own lists, read with his session.
    Playlists,
    Tracks { from: String },
    /// A genre's newest records, each opening its tracks.
    Releases { from: String },
}

impl Lens {
    /// `top` · `charts` · `genres` · `tracks`, for the page's chips.
    pub fn key(&self) -> &'static str {
        match self {
            Lens::Top => "top",
            Lens::Charts => "charts",
            Lens::Genres => "genres",
            Lens::Playlists => "lists",
            Lens::Tracks { .. } => "tracks",
            Lens::Releases { .. } => "releases",
        }
    }
}

/// A fetch, kept so it can be replayed when the session finishes renewing.
#[derive(Clone)]
enum Want {
    TopTracks,
    Charts,
    Genres,
    Playlists,
    Chart(i64, String),
    Playlist(i64, String),
    Search(String),
    /// Charts whose name or DJ matches the field, while CHARTS is on screen.
    SearchCharts(String),
    /// A genre's tracks by lens (its top hundred, newest or hype), optionally
    /// narrowed to one of its sub-genres.
    GenreTracks {
        genre: i64,
        order: Order,
        sub: Option<i64>,
    },
    GenreReleases {
        genre: i64,
        sub: Option<i64>,
    },
    /// One record's tracks.
    ReleaseTracks(i64, String),
}

enum Fetched {
    Charts(Vec<Chart>),
    Genres(Vec<Genre>),
    Playlists(Vec<Playlist>),
    Tracks(Vec<Track>),
    Records(Vec<Record>),
}

/// Which genre he is inside, and how its list is being read: the two things
/// the chips above the table need.
#[derive(Clone, Debug)]
pub(crate) struct GenreView {
    pub id: i64,
    pub name: String,
    pub order: Order,
    pub sub: Option<i64>,
}

pub(crate) struct Runtime {
    pub(crate) phase: Phase,
    /// The access token and when it stops being good. Memory only.
    access: Option<(String, Instant)>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// The lens on screen.
    pub(crate) lens: Lens,
    /// Where the back chip returns to when the list shows tracks.
    pub(crate) parent: Lens,
    /// The search field's text (two-way with the page).
    pub(crate) query: String,
    pub(crate) busy: bool,
    /// The line under the title: how many, what is loading, or what failed.
    pub(crate) line: String,
    /// What the tracks on screen came from (`Techno…`, `search: …`).
    pub(crate) from: String,
    pub(crate) selected: i32,
    pub(crate) rows: crate::models::Rows<crate::BeatportRow>,
    charts: Vec<Chart>,
    /// Chart column on screen (`chart` · `author` · `genre` · `date` ·
    /// `tracks`). Empty keeps the order Beatport sent.
    chart_sort: String,
    chart_sort_descending: bool,
    genres: Vec<Genre>,
    playlists: Vec<Playlist>,
    /// The genre whose lenses the chips offer, while inside one.
    genre: Option<GenreView>,
    /// The global top hundred, kept apart from the tracks of a chart, a genre
    /// or a search so landing back on TOP does not show one of those.
    top_tracks: Vec<Track>,
    tracks: Vec<Track>,
    records: Vec<Record>,
    /// A fetch waiting for a session that is being renewed.
    waiting: Option<Want>,
}

enum Msg {
    SignedIn { account: String, tokens: Tokens },
    Failed(String),
    Fetched(Want, Fetched),
    FetchFailed(String),
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::SignedOut,
            access: None,
            tx,
            rx,
            lens: Lens::Top,
            parent: Lens::Top,
            query: String::new(),
            busy: false,
            line: String::new(),
            from: String::new(),
            selected: -1,
            rows: crate::models::Rows::default(),
            charts: Vec::new(),
            chart_sort: String::new(),
            chart_sort_descending: false,
            genres: Vec::new(),
            playlists: Vec::new(),
            genre: None,
            top_tracks: Vec::new(),
            tracks: Vec::new(),
            records: Vec::new(),
            waiting: None,
        }
    }
}

/// What the Preferences page shows.
pub(crate) struct Prefs {
    /// `signed-in` · `working` · `signed-out` · `failed` (the colour).
    pub state: &'static str,
    pub text: String,
    /// The account the user field starts with.
    pub account: String,
    pub client_id: String,
    pub busy: bool,
    pub signed_in: bool,
}

pub(crate) fn prefs(app: &App) -> Prefs {
    let settings = &app.state.borrow().settings.beatport;
    let (state, text) = match &app.beatport.borrow().phase {
        Phase::SignedOut => (
            "signed-out",
            od_i18n::tr("Not connected: sign in with your Beatport account.").to_string(),
        ),
        Phase::Working => ("working", od_i18n::tr("Talking to Beatport…").to_string()),
        Phase::SignedIn { account } => ("signed-in", od_i18n::trf("Signed in as {}", &[account])),
        Phase::Failed(why) => ("failed", why.clone()),
    };
    Prefs {
        state,
        text,
        account: settings.account.clone(),
        client_id: settings.client_id.clone(),
        busy: matches!(app.beatport.borrow().phase, Phase::Working),
        signed_in: matches!(app.beatport.borrow().phase, Phase::SignedIn { .. }),
    }
}

/// Signs in with the DJ's own account. The password travels to Beatport and
/// is dropped here: what comes back is the pair of tokens, and only the
/// refresh one is stored.
pub(crate) fn sign_in(app: &App, user: &str, password: &str) {
    if matches!(app.beatport.borrow().phase, Phase::Working) {
        return;
    }
    let user = user.trim().to_string();
    if user.is_empty() || password.is_empty() {
        set_failed(
            app,
            od_i18n::tr("Type the Beatport user and password first.").to_string(),
        );
        return;
    }
    // The thread owns its copy: the password is dropped when it ends.
    let password = password.to_string();
    start(app);
    let client = client(app);
    let tx = app.beatport.borrow().tx.clone();
    let spawned = spawn("od-beatport-sign-in", move || {
        let answer = client.login(&user, &password).and_then(|tokens| {
            // Whose session it is, so the line can say it.
            let account = client.account(&tokens.access_token)?;
            Ok((account.username, tokens))
        });
        let _ = tx.send(match answer {
            Ok((account, tokens)) => Msg::SignedIn { account, tokens },
            Err(e) => Msg::Failed(e.to_string()),
        });
        // The password dies with this thread.
    });
    if let Err(e) = spawned {
        set_failed(app, e.to_string());
    }
}

/// Renews the session from the stored token, to confirm it is still good and
/// to keep it from ageing out. Safe to call when nothing is stored.
pub(crate) fn resume(app: &App) {
    let token = stored_token(app);
    if token.is_empty() || matches!(app.beatport.borrow().phase, Phase::Working) {
        return;
    }
    start(app);
    let client = client(app);
    let tx = app.beatport.borrow().tx.clone();
    let spawned = spawn("od-beatport-resume", move || {
        let answer = client.refresh(&token).and_then(|tokens| {
            let account = client.account(&tokens.access_token)?;
            Ok((account.username, tokens))
        });
        let _ = tx.send(match answer {
            Ok((account, tokens)) => Msg::SignedIn { account, tokens },
            Err(e) => Msg::Failed(e.to_string()),
        });
    });
    if let Err(e) = spawned {
        set_failed(app, e.to_string());
    }
}

/// Forgets the session: the token goes from the settings, the access token
/// from memory, and the page is emptied.
pub(crate) fn sign_out(app: &App) {
    app.state.borrow_mut().change_settings(|s| {
        s.beatport.refresh_token.clear();
        s.beatport.account.clear();
    });
    {
        let mut rt = app.beatport.borrow_mut();
        rt.phase = Phase::SignedOut;
        rt.access = None;
        rt.charts.clear();
        rt.genres.clear();
        rt.playlists.clear();
        rt.genre = None;
        rt.top_tracks.clear();
        rt.tracks.clear();
        rt.records.clear();
        rt.line.clear();
        rt.waiting = None;
    }
    refresh(app);
}

/// Preferences' CHECK: a session that is signed in re-reads its account.
pub(crate) fn check(app: &App) {
    if matches!(app.beatport.borrow().phase, Phase::Working) {
        return;
    }
    resume(app);
}

/// The page was opened: say whose session it is, renewing a stored token, and
/// fetch the first lens — but only the first time, so coming back from
/// Soulseek leaves the list and the selection where he had them.
pub(crate) fn opened(app: &App) {
    if matches!(app.beatport.borrow().phase, Phase::SignedOut) && !stored_token(app).is_empty() {
        resume(app);
    }
    let loaded = {
        let rt = app.beatport.borrow();
        !rt.top_tracks.is_empty()
            || !rt.charts.is_empty()
            || !rt.genres.is_empty()
            || !rt.playlists.is_empty()
            || !rt.tracks.is_empty()
            || !rt.records.is_empty()
    };
    if loaded {
        refresh(app);
    } else {
        load(app, Lens::Top);
    }
}

/// The application identifier the requests declare: the setting, or the
/// shipped one when the field is empty.
pub(crate) fn set_client_id(app: &App, text: &str) {
    let clean = text.trim().to_string();
    app.state
        .borrow_mut()
        .change_settings(|s| s.beatport.client_id.clone_from(&clean));
    refresh(app);
}

/// Switches the list to a lens, fetching what it needs.
pub(crate) fn load(app: &App, lens: Lens) {
    {
        let mut rt = app.beatport.borrow_mut();
        rt.lens = lens.clone();
        rt.selected = -1;
        if !matches!(lens, Lens::Tracks { .. } | Lens::Releases { .. }) {
            rt.parent = lens.clone();
            rt.from.clear();
            // Changing source leaves the genre behind: its chips go with it.
            rt.genre = None;
        }
    }
    match &lens {
        Lens::Top if app.beatport.borrow().top_tracks.is_empty() => want(app, Want::TopTracks),
        Lens::Charts if app.beatport.borrow().charts.is_empty() => want(app, Want::Charts),
        Lens::Genres if app.beatport.borrow().genres.is_empty() => want(app, Want::Genres),
        Lens::Playlists if app.beatport.borrow().playlists.is_empty() => want(app, Want::Playlists),
        _ => {}
    }
    refresh(app);
}

/// The search field: what he typed and pressed Enter on. On CHARTS that is a
/// chart search; anywhere else it is the catalogue's tracks.
pub(crate) fn search(app: &App, text: &str) {
    let q = text.trim().to_string();
    if q.is_empty() {
        return;
    }
    let on_charts = matches!(app.beatport.borrow().lens, Lens::Charts);
    {
        let mut rt = app.beatport.borrow_mut();
        rt.query = q.clone();
        rt.from = od_i18n::trf("search: {}", &[&q]);
    }
    if on_charts {
        want(app, Want::SearchCharts(q));
    } else {
        want(app, Want::Search(q));
    }
}

/// A click on the list: a chart or a genre opens its tracks; a track is only
/// selected (what to do with it arrives with the handoff).
pub(crate) fn select_row(app: &App, index: i32) {
    if index < 0 {
        return;
    }
    let lens = app.beatport.borrow().lens.clone();
    match lens {
        Lens::Charts => {
            let chart = app
                .beatport
                .borrow()
                .charts
                .get(index as usize)
                .map(|c| (c.id, c.name.clone()));
            if let Some((id, name)) = chart {
                {
                    let mut rt = app.beatport.borrow_mut();
                    rt.from = name.clone();
                    rt.parent = Lens::Charts;
                }
                want(app, Want::Chart(id, name));
            }
        }
        Lens::Genres => {
            let genre = app
                .beatport
                .borrow()
                .genres
                .get(index as usize)
                .map(|g| (g.id, g.name.clone()));
            if let Some((id, name)) = genre {
                {
                    let mut rt = app.beatport.borrow_mut();
                    rt.from = name.clone();
                    rt.parent = Lens::Genres;
                    rt.genre = Some(GenreView {
                        id,
                        name,
                        order: Order::Top,
                        sub: None,
                    });
                }
                want(
                    app,
                    Want::GenreTracks {
                        genre: id,
                        order: Order::Top,
                        sub: None,
                    },
                );
            }
        }
        Lens::Releases { .. } => {
            let record = app
                .beatport
                .borrow()
                .records
                .get(index as usize)
                .map(|r| (r.id, r.name.clone()));
            if let Some((id, name)) = record {
                {
                    let mut rt = app.beatport.borrow_mut();
                    rt.from = name.clone();
                    rt.parent = Lens::Releases {
                        from: rt
                            .genre
                            .as_ref()
                            .map(|g| g.name.clone())
                            .unwrap_or_default(),
                    };
                }
                want(app, Want::ReleaseTracks(id, name));
            }
        }
        Lens::Playlists => {
            let list = app
                .beatport
                .borrow()
                .playlists
                .get(index as usize)
                .map(|p| (p.id, p.name.clone()));
            if let Some((id, name)) = list {
                {
                    let mut rt = app.beatport.borrow_mut();
                    rt.from = name.clone();
                    rt.parent = Lens::Playlists;
                }
                want(app, Want::Playlist(id, name));
            }
        }
        Lens::Top | Lens::Tracks { .. } => {
            app.beatport.borrow_mut().selected = index;
            refresh(app);
        }
    }
}

/// Goes back from the tracks to the list they came from.
pub(crate) fn back(app: &App) {
    let parent = app.beatport.borrow().parent.clone();
    // Going back from a genre (or from one of its records) leaves the genre:
    // its chips are about a list that is no longer on screen.
    if matches!(parent, Lens::Genres) {
        app.beatport.borrow_mut().genre = None;
    }
    load(app, parent);
}

/// A chip above the table: another lens of the genre, or one of its sub-genres
/// (tapped again, it goes away).
pub(crate) fn pick_chip(app: &App, id: &str) {
    let Some(current) = app.beatport.borrow().genre.clone() else {
        return;
    };
    let (order, sub) = if let Some(mode) = id.strip_prefix("mode:") {
        match mode {
            "new" => (Some(Order::Newest), current.sub),
            "hype" => (Some(Order::Hype), current.sub),
            "releases" => {
                // Its own list: the newest records, which open their tracks.
                app.beatport.borrow_mut().parent = Lens::Genres;
                want(
                    app,
                    Want::GenreReleases {
                        genre: current.id,
                        sub: current.sub,
                    },
                );
                return;
            }
            _ => (Some(Order::Top), current.sub),
        }
    } else if let Some(sub) = id.strip_prefix("sub:") {
        let sub = sub.parse::<i64>().ok();
        // The same sub-genre twice means "all of them".
        let sub = if sub == current.sub { None } else { sub };
        // The top hundred has no sub-genre (the API answers the genre only), so
        // tuning one in moves to the newest, where the filter does apply.
        let order = if current.order == Order::Top && sub.is_some() {
            Order::Newest
        } else {
            current.order
        };
        (Some(order), sub)
    } else {
        (None, current.sub)
    };
    if let Some(order) = order {
        app.beatport.borrow_mut().genre = Some(GenreView {
            order,
            sub,
            ..current.clone()
        });
        want(
            app,
            Want::GenreTracks {
                genre: current.id,
                order,
                sub,
            },
        );
    }
}

/// Drains the workers' answers. Called from the frame tick, so the settings
/// and the window change on the UI thread only.
pub(crate) fn poll(app: &App) {
    let msgs: Vec<Msg> = app.beatport.borrow().rx.try_iter().collect();
    if msgs.is_empty() {
        return;
    }
    for msg in msgs {
        match msg {
            Msg::SignedIn { account, tokens } => {
                let refresh_token = tokens.refresh_token.clone();
                let lifetime = tokens.lifetime();
                app.state.borrow_mut().change_settings(|s| {
                    s.beatport.refresh_token.clone_from(&refresh_token);
                    s.beatport.account.clone_from(&account);
                });
                let mut rt = app.beatport.borrow_mut();
                rt.access = Some((tokens.access_token, Instant::now() + lifetime));
                rt.phase = Phase::SignedIn { account };
            }
            Msg::Failed(why) => {
                let mut rt = app.beatport.borrow_mut();
                rt.phase = Phase::Failed(why.clone());
                rt.access = None;
                rt.busy = false;
                rt.waiting = None;
                rt.line = why;
            }
            Msg::Fetched(want, fetched) => apply(app, want, fetched),
            Msg::FetchFailed(why) => {
                let mut rt = app.beatport.borrow_mut();
                rt.busy = false;
                rt.line = why;
            }
        }
    }
    // A fetch that was waiting for the session goes now.
    let waiting = app.beatport.borrow_mut().waiting.take();
    if let Some(want) = waiting {
        if token(app).is_some() {
            fire(app, want);
        } else {
            app.beatport.borrow_mut().waiting = Some(want);
        }
    }
    refresh(app);
}

fn apply(app: &App, want: Want, fetched: Fetched) {
    let mut rt = app.beatport.borrow_mut();
    rt.busy = false;
    match (want, fetched) {
        (Want::TopTracks, Fetched::Tracks(tracks)) => {
            rt.line = od_i18n::trf("TOP 100 · {} tracks", &[&tracks.len()]);
            rt.from = "TOP 100".to_string();
            rt.top_tracks = tracks;
            rt.lens = Lens::Top;
            rt.parent = Lens::Top;
        }
        (Want::Charts, Fetched::Charts(charts)) => {
            rt.line = od_i18n::trf("{} charts", &[&charts.len()]);
            rt.charts = charts;
            let column = rt.chart_sort.clone();
            let descending = rt.chart_sort_descending;
            sort_charts(&mut rt.charts, &column, descending);
            rt.lens = Lens::Charts;
        }
        (Want::Genres, Fetched::Genres(genres)) => {
            rt.line = od_i18n::trf("{} genres", &[&genres.len()]);
            rt.genres = genres;
            rt.lens = Lens::Genres;
        }
        (Want::GenreTracks { genre, order, sub }, Fetched::Tracks(tracks)) => {
            let name = rt
                .genre
                .as_ref()
                .filter(|g| g.id == genre)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            let lens_name = match order {
                Order::Top => od_i18n::tr("top 100"),
                Order::Newest => od_i18n::tr("new releases"),
                Order::Hype => od_i18n::tr("hype"),
            };
            rt.line = od_i18n::trf(
                "{} · {} · {} tracks",
                &[&name, &lens_name, &tracks.len()],
            );
            rt.tracks = tracks;
            if let Some(g) = rt.genre.as_mut() {
                g.order = order;
                g.sub = sub;
                g.id = genre;
            }
            rt.lens = Lens::Tracks { from: name };
        }
        (Want::GenreReleases { genre, sub }, Fetched::Records(records)) => {
            let name = rt
                .genre
                .as_ref()
                .filter(|g| g.id == genre)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            rt.line = od_i18n::trf("{} · {} releases", &[&name, &records.len()]);
            rt.records = records;
            if let Some(g) = rt.genre.as_mut() {
                g.sub = sub;
            }
            rt.lens = Lens::Releases { from: name };
        }
        (Want::ReleaseTracks(_, name), Fetched::Tracks(tracks)) => {
            rt.line = od_i18n::trf("{} · {} tracks", &[&name, &tracks.len()]);
            rt.tracks = tracks;
            rt.lens = Lens::Tracks { from: name };
        }
        (Want::Playlists, Fetched::Playlists(playlists)) => {
            rt.line = od_i18n::trf("{} lists of yours", &[&playlists.len()]);
            rt.playlists = playlists;
            rt.lens = Lens::Playlists;
        }
        (Want::Chart(_, name), Fetched::Tracks(tracks))
        | (Want::Playlist(_, name), Fetched::Tracks(tracks)) => {
            rt.line = od_i18n::trf("{} · {} tracks", &[&name, &tracks.len()]);
            rt.tracks = tracks;
            rt.lens = Lens::Tracks { from: name };
        }
        (Want::Search(q), Fetched::Tracks(tracks)) => {
            rt.line = if tracks.is_empty() {
                od_i18n::trf("Nothing found for {}", &[&q])
            } else {
                od_i18n::trf("{} results for {}", &[&tracks.len(), &q])
            };
            rt.from = od_i18n::trf("search: {}", &[&q]);
            rt.tracks = tracks;
            rt.lens = Lens::Tracks { from: q };
        }
        (Want::SearchCharts(q), Fetched::Charts(charts)) => {
            rt.line = if charts.is_empty() {
                od_i18n::trf("No charts found for {}", &[&q])
            } else {
                od_i18n::trf("{} charts for {}", &[&charts.len(), &q])
            };
            rt.from = od_i18n::trf("search: {}", &[&q]);
            rt.charts = charts;
            let column = rt.chart_sort.clone();
            let descending = rt.chart_sort_descending;
            sort_charts(&mut rt.charts, &column, descending);
            rt.lens = Lens::Charts;
            rt.parent = Lens::Charts;
        }
        _ => {}
    }
    rt.selected = -1;
    drop(rt);
    refresh(app);
}

/// Asks for something, with a token or once the session is renewed.
fn want(app: &App, want: Want) {
    if stored_token(app).is_empty() && matches!(app.beatport.borrow().phase, Phase::SignedOut) {
        app.beatport.borrow_mut().line =
            od_i18n::tr("Sign in from Preferences › Beatport to browse the catalogue.").to_string();
        refresh(app);
        return;
    }
    match token(app) {
        Some(_) => fire(app, want),
        None => {
            let mut rt = app.beatport.borrow_mut();
            rt.waiting = Some(want);
            rt.busy = true;
            rt.line = od_i18n::tr("Talking to Beatport…").to_string();
            drop(rt);
            refresh(app);
            resume(app);
        }
    }
}

/// Runs one fetch on a worker thread.
fn fire(app: &App, want: Want) {
    let Some(access) = token(app) else {
        app.beatport.borrow_mut().waiting = Some(want);
        return;
    };
    let client = client(app);
    let tx = app.beatport.borrow().tx.clone();
    {
        let mut rt = app.beatport.borrow_mut();
        rt.busy = true;
        rt.line = od_i18n::tr("Asking Beatport…").to_string();
    }
    refresh(app);
    let asked = want.clone();
    let spawned = spawn("od-beatport-fetch", move || {
        let answer = match &asked {
            Want::TopTracks => client.top_tracks(&access, 100).map(Fetched::Tracks),
            Want::Charts => client.charts(&access, 1, 60).map(Fetched::Charts),
            Want::Genres => client.genres(&access).map(Fetched::Genres),
            Want::Playlists => client.my_playlists(&access).map(Fetched::Playlists),
            Want::Playlist(id, _) => client.playlist_tracks(&access, *id, 100).map(Fetched::Tracks),
            Want::GenreTracks { genre, order, sub } => client
                .genre_tracks(&access, *genre, *sub, *order, 100)
                .map(Fetched::Tracks),
            Want::GenreReleases { genre, sub } => client
                .genre_releases(&access, *genre, *sub, 100)
                .map(Fetched::Records),
            Want::ReleaseTracks(id, _) => {
                client.release_tracks(&access, *id, 100).map(Fetched::Tracks)
            }
            Want::Chart(id, _) => client.chart_tracks(&access, *id, 100).map(Fetched::Tracks),
            Want::Search(q) => client.search(&access, q, 60).map(Fetched::Tracks),
            Want::SearchCharts(q) => client.search_charts(&access, q, 60).map(Fetched::Charts),
        };
        let msg = match answer {
            Ok(f) => Msg::Fetched(asked, f),
            Err(e) => Msg::FetchFailed(e.to_string()),
        };
        let _ = tx.send(msg);
    });
    if let Err(e) = spawned {
        app.beatport.borrow_mut().line = e.to_string();
    }
}

/// A token that is still good for a while.
fn token(app: &App) -> Option<String> {
    let rt = app.beatport.borrow();
    let (token, until) = rt.access.as_ref()?;
    (Instant::now() + Duration::from_secs(30) < *until).then(|| token.clone())
}

fn stored_token(app: &App) -> String {
    app.state
        .borrow()
        .settings
        .beatport
        .refresh_token
        .trim()
        .to_string()
}

fn client(app: &App) -> Client {
    let id = app.state.borrow().settings.beatport.client_id.clone();
    Client::new().with_client_id(&id)
}

fn start(app: &App) {
    let mut rt = app.beatport.borrow_mut();
    rt.phase = Phase::Working;
    rt.access = None;
    drop(rt);
    refresh(app);
}

fn set_failed(app: &App, why: String) {
    app.beatport.borrow_mut().phase = Phase::Failed(why);
    refresh(app);
}

/// What the selected track asks Soulseek for.
fn pick(app: &App) -> Option<String> {
    let rt = app.beatport.borrow();
    if !matches!(rt.lens, Lens::Top | Lens::Tracks { .. }) || rt.selected < 0 {
        return None;
    }
    let tracks = if matches!(rt.lens, Lens::Top) {
        &rt.top_tracks
    } else {
        &rt.tracks
    };
    tracks.get(rt.selected as usize).map(|t| t.search_text())
}

/// A line's own button: that row is selected and its search goes to Soulseek
/// written, with the Soulseek page on screen. Nothing is searched or
/// downloaded here — he presses SEARCH there and picks the file himself.
pub(crate) fn handoff_row(app: &App, index: i32) {
    if index < 0 {
        return;
    }
    app.beatport.borrow_mut().selected = index;
    handoff(app);
}

/// The handoff: the search goes to Soulseek written, and the Soulseek page is
/// the one on screen.
pub(crate) fn handoff(app: &App) {
    let Some(what) = pick(app) else {
        return;
    };
    if what.trim().is_empty() {
        return;
    }
    app.ui.set_soulseek_query(what.clone().into());
    // Always the search view: coming from Downloads it would land on the
    // list, not on the field it just wrote.
    app.ui.set_soulseek_view("search".into());
    app.ui.invoke_select_section("soulseek".into());
    crate::soulseek::handed(app, "Beatport");
}

/// The page's controls (its section, its chips and its list).
pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    ui.on_beatport_search(handler!(app, |a| {
        let text = a.ui.get_beatport_query().to_string();
        search(&a, &text)
    }));
    ui.on_beatport_load(handler!(app, |a, lens: SharedString| {
        match lens.as_str() {
            "top" => load(&a, Lens::Top),
            "genres" => load(&a, Lens::Genres),
            "lists" => load(&a, Lens::Playlists),
            _ => {
                // Charts is the way back from a chart search: reload the
                // published list instead of keeping those results.
                a.beatport.borrow_mut().charts.clear();
                load(&a, Lens::Charts);
            }
        }
    }));
    ui.on_beatport_back(handler!(app, |a| back(&a)));
    ui.on_beatport_handoff(handler!(app, |a, i: i32| handoff_row(&a, i)));
    ui.on_beatport_select_row(handler!(app, |a, row: i32| select_row(&a, row)));
    ui.on_beatport_chip(handler!(app, |a, id: SharedString| pick_chip(&a, &id)));
    ui.on_beatport_sort(handler!(app, |a, column: SharedString| {
        sort_charts_by(&a, column.as_str())
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(name: &str, author: &str, genre: &str, date: &str, tracks: u32) -> Chart {
        Chart {
            name: name.into(),
            publish_date: date.into(),
            track_count: tracks,
            person: Some(od_beatport::Person {
                owner_name: author.into(),
            }),
            genres: vec![od_beatport::Named {
                name: genre.into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn chart_date_sort_puts_the_newest_first() {
        let mut charts = vec![
            chart("Old", "A", "House", "2009-07-29T10:44:25-06:00", 10),
            chart("New", "B", "Techno", "2024-07-12T00:00:00-06:00", 19),
            chart("Mid", "C", "House", "2021-05-28T00:00:00-06:00", 12),
        ];
        sort_charts(&mut charts, "date", true);
        let names: Vec<_> = charts.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["New", "Mid", "Old"]);
        sort_charts(&mut charts, "chart", false);
        let names: Vec<_> = charts.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Mid", "New", "Old"]);
    }
}

fn spawn(name: &'static str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(|_| ())
}

/// One track line, shared by the global top and the other track lists.
fn track_row(t: &Track, selected: bool) -> crate::BeatportRow {
    crate::BeatportRow {
        kind: "track".into(),
        title: t.title().into(),
        sub: t.artists_line().into(),
        meta: t.label().into(),
        bpm: t.bpm.map(|b| b.to_string()).unwrap_or_default().into(),
        key: t.key_line().into(),
        length: t.length().into(),
        price: t
            .price
            .as_ref()
            .map(|p| p.display.clone())
            .unwrap_or_default()
            .into(),
        year: t.year().into(),
        page: t.page().into(),
        search: t.search_text().into(),
        count: 0,
        selected,
    }
}

/// Rebuilds the lines on screen and pushes the page's state into the window.
fn refresh(app: &App) {
    crate::preferences::refresh_beatport(app);
    let rt = app.beatport.borrow_mut();
    let selected = rt.selected;
    let mut lines = Vec::new();
    match rt.lens.clone() {
        Lens::Charts => {
            for c in &rt.charts {
                lines.push(crate::BeatportRow {
                    kind: "chart".into(),
                    title: c.name.clone().into(),
                    sub: c.author().into(),
                    meta: c
                        .genres
                        .first()
                        .map(|g| g.name.clone())
                        .unwrap_or_default()
                        .into(),
                    bpm: String::new().into(),
                    key: String::new().into(),
                    length: String::new().into(),
                    price: String::new().into(),
                    year: c.date().into(),
                    page: c.page().into(),
                    search: String::new().into(),
                    count: c.track_count as i32,
                    selected: false,
                });
            }
        }
        Lens::Genres => {
            for g in &rt.genres {
                lines.push(crate::BeatportRow {
                    kind: "genre".into(),
                    title: g.name.clone().into(),
                    sub: g.family().into(),
                    meta: String::new().into(),
                    bpm: String::new().into(),
                    key: String::new().into(),
                    length: String::new().into(),
                    price: String::new().into(),
                    year: String::new().into(),
                    page: String::new().into(),
                    search: String::new().into(),
                    count: g.sub_genres.len() as i32,
                    selected: false,
                });
            }
        }
        Lens::Releases { .. } => {
            for r in &rt.records {
                lines.push(crate::BeatportRow {
                    kind: "release".into(),
                    title: r.name.clone().into(),
                    sub: r.artists_line().into(),
                    meta: r.label_name().into(),
                    bpm: r.bpm_line().into(),
                    key: String::new().into(),
                    length: String::new().into(),
                    price: String::new().into(),
                    year: r.year().into(),
                    page: r.page().into(),
                    search: String::new().into(),
                    count: r.track_count as i32,
                    selected: selected == lines.len() as i32,
                });
            }
        }
        Lens::Playlists => {
            for p in &rt.playlists {
                lines.push(crate::BeatportRow {
                    kind: "playlist".into(),
                    title: p.name.clone().into(),
                    sub: p.genres_line().into(),
                    meta: p.bpm_line().into(),
                    bpm: String::new().into(),
                    key: String::new().into(),
                    length: String::new().into(),
                    price: String::new().into(),
                    year: p.year().into(),
                    page: String::new().into(),
                    search: String::new().into(),
                    count: p.track_count as i32,
                    selected: false,
                });
            }
        }
        Lens::Top => {
            for (i, t) in rt.top_tracks.iter().enumerate() {
                lines.push(track_row(t, selected == i as i32));
            }
        }
        Lens::Tracks { .. } => {
            for (i, t) in rt.tracks.iter().enumerate() {
                lines.push(track_row(t, selected == i as i32));
            }
        }
    }
    rt.rows.sync_eq(lines);
    // The chips: which lens of this genre is on, and its sub-genres.
    let mut chips: Vec<crate::BeatportChip> = Vec::new();
    if let Some(g) = &rt.genre {
        for (order, id) in [
            (Order::Top, "top"),
            (Order::Newest, "new"),
            (Order::Hype, "hype"),
        ] {
            chips.push(crate::BeatportChip {
                id: format!("mode:{id}").into(),
                label: match order {
                    Order::Top => od_i18n::tr("TOP 100"),
                    Order::Newest => od_i18n::tr("NEW"),
                    Order::Hype => od_i18n::tr("HYPE"),
                }
                .into(),
                active: g.order == order,
            });
        }
        chips.push(crate::BeatportChip {
            id: "mode:releases".into(),
            label: od_i18n::tr("RELEASES").into(),
            active: matches!(rt.lens, Lens::Releases { .. }),
        });
        if let Some(genre) = rt.genres.iter().find(|x| x.id == g.id) {
            for sub in &genre.sub_genres {
                chips.push(crate::BeatportChip {
                    id: format!("sub:{}", sub.id).into(),
                    label: sub.name.to_uppercase().into(),
                    active: g.sub == Some(sub.id),
                });
            }
        }
    }
    let (lens, line, busy, from, signed_in, can_back, sort_column, sort_descending) = (
        rt.lens.key().to_string(),
        rt.line.clone(),
        rt.busy,
        rt.from.clone(),
        matches!(rt.phase, Phase::SignedIn { .. }),
        matches!(rt.lens, Lens::Tracks { .. } | Lens::Releases { .. }),
        rt.chart_sort.clone(),
        rt.chart_sort_descending,
    );
    drop(rt);
    let ui = &app.ui;
    // The search field is its own source of truth: pushing it back here would
    // undo what he is typing while a fetch lands.
    ui.set_beatport_lens(lens.into());
    ui.set_beatport_line(line.into());
    ui.set_beatport_busy(busy);
    ui.set_beatport_from(from.into());
    ui.set_beatport_signed_in(signed_in);
    ui.set_beatport_can_back(can_back);
    ui.set_beatport_sort_column(sort_column.into());
    ui.set_beatport_sort_descending(sort_descending);
    ui.set_beatport_chips(ModelRc::from(std::rc::Rc::new(slint::VecModel::from(chips))));
}

/// Columns the chart list can be sorted by.
const CHART_SORT: &[&str] = &["chart", "author", "genre", "date", "tracks"];

/// First click on date or track count: newest, or the longest chart, first.
fn chart_sort_descending(column: &str) -> bool {
    matches!(column, "date" | "tracks")
}

fn chart_genre(chart: &Chart) -> String {
    chart
        .genres
        .first()
        .map(|g| g.name.clone())
        .unwrap_or_default()
}

fn cmp_chart(a: &Chart, b: &Chart, column: &str) -> std::cmp::Ordering {
    match column {
        "chart" => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        "author" => a.author().to_lowercase().cmp(&b.author().to_lowercase()),
        "genre" => chart_genre(a)
            .to_lowercase()
            .cmp(&chart_genre(b).to_lowercase()),
        "date" => a
            .date()
            .cmp(&b.date())
            .then_with(|| a.publish_date.cmp(&b.publish_date)),
        "tracks" => a.track_count.cmp(&b.track_count),
        _ => std::cmp::Ordering::Equal,
    }
}

/// Sorts the charts on screen. Arrival order is the tie-breaker.
fn sort_charts(charts: &mut [Chart], column: &str, descending: bool) {
    if column.is_empty() || !CHART_SORT.contains(&column) {
        return;
    }
    let mut order: Vec<usize> = (0..charts.len()).collect();
    order.sort_by(|&ia, &ib| {
        let ord = cmp_chart(&charts[ia], &charts[ib], column);
        let ord = if descending { ord.reverse() } else { ord };
        ord.then(ia.cmp(&ib))
    });
    let sorted: Vec<Chart> = order.into_iter().map(|i| charts[i].clone()).collect();
    charts.clone_from_slice(&sorted);
}

/// Click on a chart column: sort by it, or reverse the current sort.
fn sort_charts_by(app: &App, column: &str) {
    if !matches!(app.beatport.borrow().lens, Lens::Charts) || !CHART_SORT.contains(&column) {
        return;
    }
    {
        let mut rt = app.beatport.borrow_mut();
        if rt.chart_sort == column {
            rt.chart_sort_descending = !rt.chart_sort_descending;
        } else {
            rt.chart_sort = column.to_string();
            rt.chart_sort_descending = chart_sort_descending(column);
        }
        let column = rt.chart_sort.clone();
        let descending = rt.chart_sort_descending;
        sort_charts(&mut rt.charts, &column, descending);
        rt.selected = -1;
    }
    refresh(app);
}
