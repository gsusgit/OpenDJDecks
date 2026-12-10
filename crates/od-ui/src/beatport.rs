//! Beatport: the catalogue's account (block `BP-01`; the page and the handoff
//! to Soulseek come in the blocks after it).
//!
//! What is kept is the **refresh token**, in the library meta next to the
//! other settings, plus the account's name so Preferences can say whose
//! session it is. The password goes to Beatport once, on a worker thread, and
//! is stored nowhere; the access token lives in memory and is renewed from the
//! refresh token when it ages out.
//!
//! Nothing here needs the `soulseek-rs` daemon: the catalogue is read over
//! HTTPS with the app's own TLS.

use crate::app::App;
use crossbeam_channel::{Receiver, Sender};
use od_beatport::{Client, Tokens};
use std::time::Instant;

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

pub(crate) struct Runtime {
    pub(crate) phase: Phase,
    /// The access token and when it stops being good. Memory only: a new
    /// session renews it from the refresh token.
    access: Option<(String, Instant)>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

enum Msg {
    SignedIn { account: String, tokens: Tokens },
    Failed(String),
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::SignedOut,
            access: None,
            tx,
            rx,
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
/// from memory.
pub(crate) fn sign_out(app: &App) {
    app.state.borrow_mut().change_settings(|s| {
        s.beatport.refresh_token.clear();
        s.beatport.account.clear();
    });
    let mut rt = app.beatport.borrow_mut();
    rt.phase = Phase::SignedOut;
    rt.access = None;
    drop(rt);
    refresh(app);
}

/// Preferences' CHECK: a session that is signed in re-reads its account.
pub(crate) fn check(app: &App) {
    if matches!(app.beatport.borrow().phase, Phase::Working) {
        return;
    }
    resume(app);
}

/// The page was opened: say whose session it is, renewing a stored token
/// (which also finds out whether it still works).
pub(crate) fn opened(app: &App) {
    if matches!(app.beatport.borrow().phase, Phase::SignedOut) && !stored_token(app).is_empty() {
        resume(app);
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
                rt.phase = Phase::Failed(why);
                rt.access = None;
            }
        }
    }
    refresh(app);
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

fn refresh(app: &App) {
    crate::preferences::refresh_beatport(app);
}

fn spawn(name: &'static str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(|_| ())
}
