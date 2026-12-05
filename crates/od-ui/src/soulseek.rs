//! Soulseek: search the network through the local `soulseek-rs` daemon and
//! download what you pick. Manual only: nothing searches or downloads by
//! itself (no chart, list or shop ever asks it to).
//!
//! The daemon holds the one Soulseek session this computer may have, so the
//! app never logs in itself; it asks the daemon over its Unix socket. This
//! step is the connection: the socket, whether the daemon answers and with
//! which account. Searches and downloads come in their own steps.

use crate::app::{App, handler};
use crossbeam_channel::{Receiver, Sender};
use od_soulseek::{Client, DaemonStatus};
use slint::SharedString;
use std::rc::Rc;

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

pub(crate) struct Runtime {
    pub phase: Phase,
    tx: Sender<Result<DaemonStatus, String>>,
    rx: Receiver<Result<DaemonStatus, String>>,
}

impl Default for Runtime {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            phase: Phase::Unknown,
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

/// The state ("unknown" | "checking" | "ready" | "failed") and its text.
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

/// Sets the failure state and shows it.
fn fail(app: &App, why: String) {
    app.soulseek.borrow_mut().phase = Phase::Failed(why);
    refresh(app);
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
    let spawned = std::thread::Builder::new()
        .name("od-soulseek".into())
        .spawn(move || {
            let answer = Client::from_setting(&socket)
                .status()
                .map_err(|e| e.to_string());
            let _ = tx.send(answer);
        });
    if let Err(e) = spawned {
        fail(app, e.to_string());
    }
}

/// Frame tick: the daemon's answer.
pub(crate) fn poll(app: &App) {
    let answers: Vec<_> = app.soulseek.borrow().rx.try_iter().collect();
    if answers.is_empty() {
        return;
    }
    {
        let mut rt = app.soulseek.borrow_mut();
        for answer in answers {
            rt.phase = match answer {
                Err(why) => Phase::Failed(why),
                Ok(status) => match unusable(&status) {
                    Some(why) => Phase::Failed(why),
                    None => Phase::Ready {
                        username: status.username,
                        version: status.daemon_version,
                    },
                },
            };
        }
    }
    refresh(app);
}

/// Pushes the state into the tab.
pub(crate) fn refresh(app: &App) {
    let phase = app.soulseek.borrow().phase.clone();
    let (state, text) = view(&phase);
    app.ui.set_soulseek_state(state.into());
    app.ui.set_soulseek_text(text.into());
    app.ui.set_soulseek_busy(matches!(phase, Phase::Checking));
    app.ui.set_soulseek_socket(socket(app).into());
    app.ui
        .set_soulseek_default(od_soulseek::default_socket().display().to_string().into());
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

pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    ui.on_soulseek_check(handler!(app, |a| check(&a)));
    ui.on_soulseek_set_socket(handler!(app, |a, t: SharedString| set_socket(
        &a,
        t.as_str()
    )));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_have_german() {
        for s in [
            "Another program logged in with this Soulseek account; restart soulseek-rs daemon.",
            "The Soulseek server connection dropped; the daemon reconnects by itself.",
            "The daemon is not logged in.",
            "Not checked yet.",
            "Asking the soulseek-rs daemon…",
            "Connected as {} · soulseek-rs {}",
        ] {
            assert!(od_i18n::has_german(s), "no German for {s:?}");
        }
    }

    #[test]
    fn a_lost_session_is_not_ready() {
        let mut status = DaemonStatus {
            username: "gsus".into(),
            ..Default::default()
        };
        assert_eq!(unusable(&status), None);
        status.session_loss = Some("displaced".into());
        assert!(unusable(&status).is_some());
        status.session_loss = Some("disconnected".into());
        assert!(unusable(&status).is_some());
        status.session_loss = None;
        status.username.clear();
        assert!(unusable(&status).is_some(), "not logged in");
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
        assert_eq!(view(&Phase::Failed("no daemon".into())).1, "no daemon");
    }
}
