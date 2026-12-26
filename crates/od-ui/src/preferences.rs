//! Preferences: the settings window (SPEC §12.2) — Audio, View, Analysis,
//! Controller, Keyboard, Recording, Advanced. Opens with ⌘, / Ctrl+, (the
//! platform menu and the keymap) and from the gear in the top bar; Esc or
//! ⌘W / Ctrl+W closes it. Settings are stored in the library (see
//! [`crate::settings`]) and applied live where possible.

use crate::app::{App, handler};
use crate::keymap::{self, Chord, Group, Layout, Platform};
use crate::models::model;
use crate::settings::{
    BPM_RANGES, BUFFER_SIZES, CROSSFADER_CURVES, EQ_MODES, FADER_CURVES, FONT_SIZES, GlobalConfig,
    JOG_MODES, LINE_SPACINGS, REC_GAINS, SAMPLE_RATES, SCALES, Settings, TEMPO_RANGES, ZOOM_SPANS,
};
use crate::workers::AnalysisControl;
use crate::{KeyRow, PreferencesWindow, shell};
use od_engine::{
    ChannelCommand, Command, CrossfaderCurve, DeckCommand, EqMode, FaderCurve, JogMode,
    MixerCommand, TempoRange,
};
use slint::{ComponentHandle, SharedString};
use std::path::PathBuf;
use std::rc::Rc;

/// Runtime state of the window.
pub(crate) struct Prefs {
    pub window: Option<PreferencesWindow>,
    pub layout: Layout,
    /// Settings when the app started (for "applies after restart").
    pub started: Option<Settings>,
    /// The action whose binding is being recorded.
    pub recording: Option<String>,
    /// A recorded binding that conflicts, waiting for REPLACE.
    pub pending: Option<(String, Chord)>,
    pub search: String,
    /// The action selected with the arrow keys on the Keyboard page.
    pub selected: Option<String>,
    pub message: String,
    /// Output devices offered on the Audio page (names).
    pub devices: Vec<String>,
    /// MIDI outputs offered for the clock (names).
    pub clock_ports: Vec<String>,
    /// MIDI monitor and learn (Controller page).
    pub midi: crate::midi_tools::MidiTools,
    /// Polls the MIDI monitor while it or learn runs.
    midi_timer: slint::Timer,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            window: None,
            layout: Layout::detect(),
            started: None,
            recording: None,
            pending: None,
            search: String::new(),
            selected: None,
            message: String::new(),
            devices: Vec::new(),
            clock_ports: Vec::new(),
            midi: Default::default(),
            midi_timer: slint::Timer::default(),
        }
    }
}

/// The analysis worker's settings.
pub(crate) fn analysis_control(s: &Settings, lite: bool) -> AnalysisControl {
    AnalysisControl {
        options: s.analysis_options(lite),
        detect_key: s.analysis.detect_key,
        auto: s.analysis.auto_analyse,
        auto_cues: s.analysis.auto_cues,
        requested: Vec::new(),
    }
}

/// Deck defaults (Preferences > Controller > Decks) as commands for one
/// deck: tempo range, jog mode and auto cue. Quantize is global, see
/// [`engine_settings`].
pub(crate) fn deck_defaults(s: &Settings, deck: usize) -> Vec<DeckCommand> {
    // The deck's own remembered switches win over the defaults.
    let memory = s.deck.decks.get(deck).cloned().unwrap_or_default();
    let range_id = if memory.tempo_range.is_empty() { s.deck.tempo_range.as_str() } else { memory.tempo_range.as_str() };
    let range = match range_id {
        "six" => TempoRange::Six,
        "eight" => TempoRange::Eight,
        "sixteen" => TempoRange::Sixteen,
        "wide" => TempoRange::Wide,
        _ => TempoRange::Ten,
    };
    let jog = if s.deck.jog_mode == "bend" {
        JogMode::Bend
    } else {
        JogMode::Vinyl
    };
    let sync = if s.deck.sync_mode == "tempo" {
        od_engine::SyncMode::Tempo
    } else {
        od_engine::SyncMode::Beat
    };
    vec![
        DeckCommand::SetTempoRange(range),
        DeckCommand::SetJogMode(jog),
        DeckCommand::SetAutoCue(s.deck.auto_cue),
        DeckCommand::SetSyncMode(sync),
        DeckCommand::SetKeylock(memory.master_tempo),
    ]
}

/// Mixer settings (Preferences > Controller > Mixer) for `channels`
/// channels and the master section.
pub(crate) fn mixer_settings(s: &Settings, channels: usize) -> Vec<Command> {
    let eq = if s.mixer.eq_mode == "classic" {
        EqMode::Classic
    } else {
        EqMode::Isolator
    };
    let fader = match s.mixer.fader_curve.as_str() {
        "linear" => FaderCurve::Linear,
        "sharp" => FaderCurve::Sharp,
        _ => FaderCurve::Smooth,
    };
    let xf = match s.mixer.crossfader_curve.as_str() {
        "linear" => CrossfaderCurve::Linear,
        "cut" => CrossfaderCurve::Cut,
        _ => CrossfaderCurve::ConstantPower,
    };
    let mut out = Vec::new();
    for c in 0..channels {
        out.push(Command::Channel(c, ChannelCommand::SetEqMode(eq)));
        out.push(Command::Channel(c, ChannelCommand::SetFaderCurve(fader)));
        out.push(Command::Channel(
            c,
            ChannelCommand::SetAutoGain(s.mixer.auto_gain),
        ));
        // What the DJ set by hand last time (UI-09): the crossfader side and
        // the Channel FX, the filter among them.
        if let Some(m) = s.mixer.channels.get(c) {
            let side = match m.xf.as_str() {
                "a" => od_engine::XfAssign::A,
                "b" => od_engine::XfAssign::B,
                _ => od_engine::XfAssign::Thru,
            };
            out.push(Command::Channel(c, ChannelCommand::SetCrossfaderAssign(side)));
            out.push(Command::Channel(
                c,
                ChannelCommand::SetChannelFx(crate::fx::channel_fx_kind(&m.channel_fx)),
            ));
            out.push(Command::Channel(
                c,
                ChannelCommand::SetChannelFxAmount(m.channel_fx_amount),
            ));
        }
    }
    out.push(Command::Mixer(MixerCommand::SetCrossfaderCurve(xf)));
    out
}

/// Every engine setting of the preferences for `decks` decks: deck
/// defaults, global quantize and the mixer.
pub(crate) fn engine_settings(s: &Settings, decks: usize) -> Vec<Command> {
    let mut out: Vec<Command> = Vec::new();
    for d in 0..decks {
        out.extend(deck_defaults(s, d).into_iter().map(|c| Command::Deck(d, c)));
    }
    out.push(Command::SetQuantize(s.deck.quantize));
    out.extend(mixer_settings(s, decks));
    out.extend(crate::routing::engine_commands(s));
    out.extend(fx_unit_commands(&s.mixer.units));
    out
}

/// The tempo FX units as they were left (UI-08). Nothing is switched on:
/// a unit comes back set up, not effecting the sound.
fn fx_unit_commands(units: &[crate::settings::UnitMemory]) -> Vec<Command> {
    let kind_of = |name: &str| crate::fx::kind_from_name(name).unwrap_or(od_engine::TempoFxKind::Echo);
    let mut out = Vec::new();
    for (u, m) in units.iter().enumerate() {
        let unit = |cmd| Command::TempoFx(u, cmd);
        out.push(unit(od_engine::TempoFxCommand::SetKind(kind_of(&m.kind))));
        out.push(unit(od_engine::TempoFxCommand::SetTarget(
            crate::fx::target_from_number(m.target),
        )));
        out.push(unit(od_engine::TempoFxCommand::SetLevel(m.level)));
        out.push(unit(od_engine::TempoFxCommand::SetBeats(m.beats)));
        out.push(unit(od_engine::TempoFxCommand::SetParam(m.param)));
        out.push(Command::SetTempoFxMulti(u, m.multi));
        for (i, slot) in m.slots.iter().enumerate() {
            let at_slot = i + 1;
            let at = |cmd| Command::TempoFxSlot {
                unit: u,
                slot: at_slot,
                cmd,
            };
            out.push(at(od_engine::TempoFxCommand::SetKind(kind_of(&slot.kind))));
            out.push(at(od_engine::TempoFxCommand::SetLevel(slot.level)));
            out.push(at(od_engine::TempoFxCommand::SetBeats(slot.beats)));
            out.push(at(od_engine::TempoFxCommand::SetParam(slot.param)));
        }
    }
    out
}

/// Copies the console state that has to survive a restart into the settings
/// and stores them (UI-08/UI-09): the crossfader side and the Channel FX of
/// every channel, and the FX unit setup. Called on a clean exit.
pub(crate) fn remember_console(app: &App) {
    let Some(state) = crate::engine::snapshot(app) else {
        return;
    };
    let unit_memory = |u: &od_engine::TempoFxState| crate::settings::UnitMemory {
        kind: crate::fx::kind_name(u.kind).into(),
        level: u.level,
        beats: u.beats,
        param: u.param,
        target: crate::fx::target_number(u.target),
        multi: false,
        slots: Vec::new(),
    };
    let channels: Vec<crate::settings::ChannelMemory> = (0..state.decks_count)
        .map(|c| {
            let ch = &state.channels[c];
            crate::settings::ChannelMemory {
                xf: match ch.xf_assign {
                    od_engine::XfAssign::A => "a",
                    od_engine::XfAssign::B => "b",
                    od_engine::XfAssign::Thru => "thru",
                }
                .into(),
                channel_fx: crate::fx::channel_fx_name(ch.channel_fx).into(),
                channel_fx_amount: ch.channel_fx_amount,
            }
        })
        .collect();
    let units: Vec<crate::settings::UnitMemory> = state
        .tempo_fx
        .iter()
        .enumerate()
        .map(|(u, unit)| {
            let mut m = unit_memory(unit);
            m.multi = state.tempo_fx_multi[u.min(state.tempo_fx_multi.len() - 1)];
            m.slots = state.tempo_fx_slots[u]
                .iter()
                .map(unit_memory)
                .collect();
            m
        })
        .collect();
    app.state.borrow_mut().change_settings(|s| {
        s.mixer.channels = channels.clone();
        s.mixer.units = units.clone();
    });
}

/// Starting zoom of the deck waveforms (`decks.zoom`, 1 = 8 s across) for
/// Preferences > View > Waveform zoom.
pub(crate) fn default_deck_zoom(s: &Settings) -> f64 {
    s.view.zoom_span as f64 / 8.0
}

/// Deck waveform zoom to restore at start: the level last left on the
/// waveforms, or the Preferences > View > Waveform zoom default.
pub(crate) fn saved_deck_zoom(s: &Settings) -> f64 {
    s.view
        .deck_zoom
        .filter(|z| z.is_finite())
        .map(|z| z.clamp(0.125, 4.0))
        .unwrap_or_else(|| default_deck_zoom(s))
}

/// Sends the deck defaults and mixer settings to the engine, if it runs.
/// Call once right after the engine starts (`engine::ensure_engine`).
pub(crate) fn apply_engine_settings(app: &App) {
    if app.engine.borrow().engine.is_none() {
        return;
    }
    let s = app.state.borrow().settings.clone();
    crate::engine::switches_sent();
    for c in engine_settings(&s, crate::decks::DECKS) {
        crate::engine::send(app, c);
    }
}

/// Sends only the commands of one changed deck / mixer setting (so a live
/// change does not reset what the DJ changed on the decks since).
fn apply_engine_key(app: &App, key: &str) {
    if app.engine.borrow().engine.is_none() {
        return;
    }
    let s = app.state.borrow().settings.clone();
    let decks = crate::decks::DECKS;
    let all = engine_settings(&s, decks);
    let wanted = |c: &Command| match (key, c) {
        ("deck.tempo-range", Command::Deck(_, DeckCommand::SetTempoRange(_))) => true,
        ("deck.jog-mode", Command::Deck(_, DeckCommand::SetJogMode(_))) => true,
        ("deck.auto-cue", Command::Deck(_, DeckCommand::SetAutoCue(_))) => true,
        ("deck.sync-mode", Command::Deck(_, DeckCommand::SetSyncMode(_))) => true,
        ("deck.quantize", Command::SetQuantize(_)) => true,
        ("mixer.eq-mode", Command::Channel(_, ChannelCommand::SetEqMode(_))) => true,
        ("mixer.fader-curve", Command::Channel(_, ChannelCommand::SetFaderCurve(_))) => true,
        ("mixer.auto-gain", Command::Channel(_, ChannelCommand::SetAutoGain(_))) => true,
        ("mixer.crossfader-curve", Command::Mixer(MixerCommand::SetCrossfaderCurve(_))) => true,
        _ => false,
    };
    crate::engine::switches_sent();
    for c in all.into_iter().filter(wanted) {
        crate::engine::send(app, c);
    }
}

/// [67] The routing's engine side (external mixer, split cue) and the
/// mixer column's view of it.
fn apply_routing_engine(app: &App) {
    let s = app.state.borrow().settings.clone();
    for c in crate::routing::engine_commands(&s) {
        crate::engine::send(app, c);
    }
    crate::routing::refresh_mixer(app);
}

/// Callbacks of the main window are wired in `shell`; the Preferences
/// window wires its own when first opened.
pub(crate) fn wire(app: &Rc<App>) {
    let started = app.state.borrow().settings.clone();
    app.prefs.borrow_mut().started = Some(started);
    // Closing the main window ends the app, Preferences included.
    let weak = Rc::downgrade(app);
    app.ui.window().on_close_requested(move || {
        if let Some(a) = weak.upgrade() {
            if needs_quit_confirm(&a) {
                // Ask inside the app (borderless modal) instead of blocking
                // in a native dialog; QUIT then finishes the close.
                ask_quit(&a);
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            close(&a);
        }
        slint::CloseRequestResponse::HideWindow
    });
    wire_confirm(app);
}

/// Closing the window while a deck plays asks first, so a set does not end
/// by a stray click; the kiosk has no window to close.
fn needs_quit_confirm(app: &App) -> bool {
    let playing = crate::engine::snapshot(app).is_some_and(|s| s.decks.iter().any(|d| d.playing));
    playing && !app.state.borrow().config.kiosk
}

/// What the shared in-app confirmation modal is asking right now.
enum PendingConfirm {
    Quit,
    ExportArchive(PathBuf),
}

thread_local! {
    static PENDING_CONFIRM: std::cell::RefCell<Option<PendingConfirm>> =
        const { std::cell::RefCell::new(None) };
}

fn wire_confirm(app: &Rc<App>) {
    let g = app.ui.global::<crate::ConfirmDialog>();
    g.on_cancel(handler!(app, |a| confirm_answer(&a, false)));
    g.on_confirm(handler!(app, |a| confirm_answer(&a, true)));
}

fn show_confirm(
    app: &App,
    pending: PendingConfirm,
    title: &str,
    detail: &str,
    cancel: &str,
    confirm: &str,
    danger: bool,
) {
    PENDING_CONFIRM.with(|c| *c.borrow_mut() = Some(pending));
    let g = app.ui.global::<crate::ConfirmDialog>();
    g.set_title(od_i18n::tr(title).into());
    g.set_detail(od_i18n::tr(detail).into());
    g.set_cancel_label(od_i18n::tr(cancel).into());
    g.set_confirm_label(od_i18n::tr(confirm).into());
    g.set_danger(danger);
    g.set_open(true);
}

fn ask_quit(app: &App) {
    show_confirm(
        app,
        PendingConfirm::Quit,
        "Quit OpenDJDecks?",
        "A deck is playing right now. Quit anyway?",
        "CANCEL",
        "QUIT",
        true,
    );
}

/// Asks whether the library archive export should include the audio files.
/// The export starts once the modal is answered (YES: with audio, NO or
/// Esc: without, as the old native Yes/No dialog did).
pub(crate) fn ask_export_archive(app: &App, path: PathBuf) {
    show_confirm(
        app,
        PendingConfirm::ExportArchive(path),
        "Export library archive",
        "Include the audio files? The archive then holds everything to move the library to another computer.",
        "NO",
        "YES",
        false,
    );
}

fn confirm_answer(app: &App, yes: bool) {
    app.ui.global::<crate::ConfirmDialog>().set_open(false);
    let Some(pending) = PENDING_CONFIRM.with(|c| c.borrow_mut().take()) else {
        return;
    };
    match pending {
        PendingConfirm::Quit => {
            if yes {
                // Same as a normal close: Preferences closes with the main
                // window, which is hidden; the event loop then ends and
                // App::run does its usual cleanup.
                close(app);
                let _ = app.ui.hide();
                // Ends the loop even if the booth or LIGHTING window is
                // still open; App::run then saves and cleans up as usual.
                let _ = slint::quit_event_loop();
            }
        }
        PendingConfirm::ExportArchive(path) => crate::import::export_archive(app, &path, yes),
    }
}

/// Opens (or raises) the Preferences window.
pub(crate) fn open(app: &Rc<App>) {
    let existing = app.prefs.borrow().window.as_ref().map(|w| w.as_weak());
    if let Some(w) = existing.and_then(|w| w.upgrade()) {
        refresh(app);
        let _ = w.show();
        w.invoke_focus_keys();
        return;
    }
    let w = match PreferencesWindow::new() {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "preferences window");
            return;
        }
    };
    {
        let st = app.state.borrow();
        shell::apply_theme(&w.global::<crate::Theme>(), &st.settings, st.config.lite);
    }
    w.set_platform_note(
        if Platform::current() == Platform::Mac {
            od_i18n::tr("OPEN WITH ⌘,  ·  CLOSE WITH ESC OR ⌘W")
        } else {
            od_i18n::tr("OPEN WITH CTRL+,  ·  CLOSE WITH ESC OR CTRL+W")
        }
        .into(),
    );
    wire_window(app, &w);
    shell::wire_tooltips(app, &w.global::<crate::TooltipState>());
    app.prefs.borrow_mut().window = Some(w);
    refresh(app);
    if let Some(w) = app.prefs.borrow().window.as_ref() {
        let _ = w.show();
        w.invoke_focus_keys();
    }
}

fn close(app: &App) {
    let mut p = app.prefs.borrow_mut();
    p.recording = None;
    p.pending = None;
    p.message.clear();
    if let Some(w) = p.window.as_ref() {
        let _ = w.hide();
    }
}

fn with_window(app: &App, f: impl FnOnce(&PreferencesWindow)) {
    let w = app.prefs.borrow().window.as_ref().map(|w| w.as_weak());
    if let Some(w) = w.and_then(|w| w.upgrade()) {
        f(&w);
    }
}

/// The Soulseek page's state and settings, pushed while the window is open
/// (cheap: no device or library work).
pub(crate) fn refresh_soulseek(app: &App) {
    let p = crate::soulseek::prefs(app);
    with_window(app, |w| {
        w.set_soulseek_state(p.state.into());
        w.set_soulseek_text(p.text.into());
        w.set_soulseek_socket(p.socket.into());
        w.set_soulseek_default(p.default.into());
        w.set_soulseek_dir(p.dir.into());
        w.set_soulseek_default_dir(p.default_dir.into());
        w.set_soulseek_auto_start(p.auto_start);
        w.set_soulseek_busy(p.busy);
    });
}

/// The Beatport page's state and settings, pushed while the window is open.
pub(crate) fn refresh_beatport(app: &App) {
    let p = crate::beatport::prefs(app);
    with_window(app, |w| {
        w.set_beatport_state(p.state.into());
        w.set_beatport_text(p.text.into());
        w.set_beatport_account(p.account.into());
        w.set_beatport_client_id(p.client_id.into());
        w.set_beatport_busy(p.busy);
        w.set_beatport_signed_in(p.signed_in);
    });
}

/// The Spotify page's state and Client ID, pushed while the window is open.
pub(crate) fn refresh_spotify(app: &App) {
    let p = crate::spotify::prefs(app);
    with_window(app, |w| {
        w.set_spotify_state(p.state.into());
        w.set_spotify_text(p.text.into());
        w.set_spotify_client_id(p.client_id.into());
        w.set_spotify_busy(p.busy);
        w.set_spotify_signed_in(p.signed_in);
        w.set_spotify_redirect(od_spotify::REDIRECT_URI.into());
    });
}

/// Pushes AI & Tags settings and live provider status into the Preferences window.
pub(crate) fn refresh_tag_cleaner(app: &App) {
    let cfg = app.state.borrow().settings.tag_cleaner.clone();
    let creds = crate::tag_cleaner::creds::load();
    let status = crate::tag_cleaner::provider::detect_provider_status(&cfg, &creds);
    let provider_idx = crate::tag_cleaner::provider::AI_PROVIDERS
        .iter()
        .position(|p| *p == cfg.ai_provider.as_str())
        .unwrap_or(0) as i32;
    let hint = crate::tag_cleaner::provider::model_hint(&cfg.ai_provider);
    with_window(app, |w| {
        w.set_tag_ai_provider(provider_idx);
        w.set_tag_ai_model(cfg.ai_model.clone().into());
        w.set_tag_ai_model_hint(hint.into());
        w.set_tag_custom_base_url(cfg.custom_base_url.clone().into());
        w.set_tag_custom_has_key(creds.has_custom_api_key());
        w.set_tag_ai_state(status.state.as_str().into());
        w.set_tag_ai_status(status.message.clone().into());
        w.set_tag_discogs_has_token(creds.has_discogs_token());
        w.set_tag_cleanup_junk(cfg.cleanup_junk);
        w.set_tag_fetch_artwork(cfg.fetch_artwork);
        w.set_tag_rename_files(cfg.rename_files);
        w.set_tag_backup_before_write(cfg.backup_before_write);
    });
}

/// Runs `f` on the Preferences window's theme, if the window exists.
pub(crate) fn with_theme(app: &App, f: impl FnOnce(&crate::Theme<'_>)) {
    with_window(app, |w| f(&w.global::<crate::Theme>()));
}

/// The BPM ranges to offer and the selected one: the presets, plus a stored
/// range that is not one of them (older settings), which stays selected.
pub(crate) fn bpm_choices(stored: (u32, u32)) -> (Vec<(u32, u32)>, i32) {
    let mut ranges = BPM_RANGES.to_vec();
    if !ranges.contains(&stored) {
        ranges.push(stored);
    }
    let selected = index_of(&ranges, &stored);
    (ranges, selected)
}

fn index_of<T: PartialEq>(list: &[T], v: &T) -> i32 {
    list.iter()
        .position(|x| x == v)
        .map(|i| i as i32)
        .unwrap_or(0)
}

fn strings(v: Vec<String>) -> slint::ModelRc<SharedString> {
    model(v.into_iter().map(SharedString::from).collect())
}

/// Pushes every setting into the window.
pub(crate) fn refresh(app: &App) {
    refresh_soulseek(app);
    refresh_beatport(app);
    refresh_spotify(app);
    refresh_tag_cleaner(app);
    let devices: Vec<String> = od_audio_io::list_devices(od_audio_io::Backend::Default)
        .map(|d| {
            d.into_iter()
                .filter(|d| d.max_output_channels > 0)
                .map(|d| d.name)
                .collect()
        })
        .unwrap_or_default();
    app.prefs.borrow_mut().devices = devices.clone();
    let ports = crate::routing::midi_outputs();
    app.prefs.borrow_mut().clock_ports = ports.clone();
    let clock_line = crate::routing::clock_line();
    let st = app.state.borrow();
    let s = &st.settings;
    let started = app
        .prefs
        .borrow()
        .started
        .clone()
        .unwrap_or_else(|| s.clone());
    let engine_line = app.engine.borrow().message.clone();
    with_window(app, |w| {
        // Audio.
        let mut names = vec![od_i18n::tr("Automatic").to_string()];
        names.extend(devices.iter().cloned());
        let mut sel = devices
            .iter()
            .position(|d| *d == s.audio.device)
            .map(|i| i as i32 + 1)
            .unwrap_or(0);
        if !s.audio.device.is_empty() && sel == 0 {
            names.push(od_i18n::trf("{} (not connected)", &[&s.audio.device]));
            sel = names.len() as i32 - 1;
        }
        w.set_audio_devices(strings(names));
        w.set_audio_device(sel);
        w.set_buffer_options(strings(
            BUFFER_SIZES
                .iter()
                .map(|b| {
                    if *b == 0 {
                        od_i18n::tr("AUTO").to_string()
                    } else {
                        b.to_string()
                    }
                })
                .collect(),
        ));
        w.set_buffer(index_of(&BUFFER_SIZES, &s.audio.buffer));
        w.set_rate_options(strings(
            SAMPLE_RATES
                .iter()
                .map(|r| {
                    if *r == 0 {
                        od_i18n::tr("DEVICE").to_string()
                    } else {
                        format!("{:.1} kHz", *r as f64 / 1000.0).replace(".0 ", " ")
                    }
                })
                .collect(),
        ));
        w.set_rate(index_of(&SAMPLE_RATES, &s.audio.sample_rate));
        w.set_headphones(index_of(
            &["auto", "12", "34", "56", "78", "off"],
            &s.audio.headphones.as_str(),
        ));
        // [67] Routing.
        w.set_master_out(index_of(&["12", "34", "56", "78", "off"], &s.audio.master.as_str()));
        w.set_split_one(s.audio.split_one);
        let mut cue = vec![od_i18n::tr("The output device").to_string()];
        cue.extend(devices.iter().cloned());
        let mut cue_sel = devices
            .iter()
            .position(|d| *d == s.audio.cue_device)
            .map(|i| i as i32 + 1)
            .unwrap_or(0);
        if !s.audio.cue_device.is_empty() && cue_sel == 0 {
            cue.push(od_i18n::trf("{} (not connected)", &[&s.audio.cue_device]));
            cue_sel = cue.len() as i32 - 1;
        }
        w.set_cue_devices(strings(cue));
        w.set_cue_device(cue_sel);
        w.set_external_mixer(crate::routing::external(&s.audio));
        let decks = app.decks.borrow().deck_count.clamp(2, od_engine::MAX_DECKS);
        w.set_deck_outs(model(
            (0..decks)
                .map(|d| {
                    let code = s.audio.deck_outputs.get(d).map_or("off", |c| c.as_str());
                    index_of(&["12", "34", "56", "78", "off"], &code)
                })
                .collect(),
        ));
        let mut clock = vec![od_i18n::tr("Off").to_string()];
        clock.extend(ports.iter().cloned());
        let mut clock_sel = ports
            .iter()
            .position(|p| *p == s.audio.clock_out)
            .map(|i| i as i32 + 1)
            .unwrap_or(0);
        if !s.audio.clock_out.is_empty() && clock_sel == 0 {
            clock.push(od_i18n::trf("{} (not connected)", &[&s.audio.clock_out]));
            clock_sel = clock.len() as i32 - 1;
        }
        w.set_clock_ports(strings(clock));
        w.set_clock_port(clock_sel);
        w.set_clock_status(clock_line.clone().into());
        w.set_audio_status(engine_line.into());
        // Device, buffer and headphones apply at once; the engine's sample rate
        // is fixed while it runs.
        w.set_audio_pending(s.audio.sample_rate != started.audio.sample_rate);
        // View.
        w.set_language(index_of(&["", "en", "de", "es"], &s.view.language.as_str()));
        w.set_notation(index_of(
            &["camelot", "openkey", "musical"],
            &s.view.key_notation.as_str(),
        ));
        w.set_scale_options(strings(
            SCALES
                .iter()
                .map(|f| format!("{}%", (f * 100.0).round()))
                .collect(),
        ));
        w.set_scale(
            SCALES
                .iter()
                .position(|f| (f - s.view.scale).abs() < 0.01)
                .map(|i| i as i32)
                .unwrap_or(1),
        );
        w.set_colorblind(s.view.colorblind_safe);
        w.set_high_contrast(s.view.high_contrast);
        // Live previews ([48]): the waveform as it is drawn now, the scale
        // and the deck layout.
        w.set_preview_wave(crate::render::preview(&preview_waveform(), 480, 56));
        w.set_preview_scale(s.view.scale);
        w.set_deck_layout(index_of(&["simple", "standard", "full"], &s.perform.layout.as_str()));
        w.set_reduced_motion(s.view.reduced_motion);
        w.set_bar_counter(index_of(
            &crate::settings::BAR_COUNTERS,
            &s.view.bar_counter.as_str(),
        ));
        w.set_deck_time(index_of(&crate::settings::DECK_TIMES, &s.view.deck_time.as_str()));
        w.set_appearance(index_of(
            &crate::settings::APPEARANCES,
            &s.view.appearance.as_str(),
        ));
        let light = w.global::<crate::Theme>().get_light();
        let cards: Vec<crate::ThemeCard> = crate::palette::IDS
            .iter()
            .zip(crate::palette::NAMES)
            .map(|(id, name)| {
                let p = crate::palette::resolve(id, light, s.view.high_contrast, s.view.colorblind_safe);
                let c = |rgb: crate::palette::Rgb| slint::Color::from_rgb_u8(rgb.0, rgb.1, rgb.2);
                crate::ThemeCard {
                    id: (*id).into(),
                    name: (*name).into(),
                    ground: c(p.ground),
                    band: c(p.ground_band),
                    plate: c(p.plate),
                    ink: c(p.bone),
                    live: c(p.w546),
                    attention: c(p.w589),
                    fault: c(p.w656),
                }
            })
            .collect();
        w.set_theme_cards(model(cards));
        w.set_theme(crate::palette::index_of(&s.view.theme) as i32);
        w.set_waveform(index_of(
            &["3band", "mono", "rgb"],
            &s.view.waveform.as_str(),
        ));
        let swatch = |stored: &str, standard: &str| {
            let hex = if stored.is_empty() { standard.to_string() } else { stored.to_string() };
            crate::settings::WAVEFORM_SWATCHES
                .iter()
                .position(|c| c.eq_ignore_ascii_case(&hex))
                .map_or(-1, |i| i as i32)
        };
        w.set_waveform_swatches(model(
            crate::settings::WAVEFORM_SWATCHES
                .iter()
                .filter_map(|hex| crate::render::parse_hex(hex))
                .map(|[r, g, b]| slint::Color::from_rgb_u8(r, g, b))
                .collect(),
        ));
        let bands = crate::palette::active();
        let low = bands.wave_low.css();
        let mid = bands.wave_mid.css();
        let high = bands.wave_high.css();
        w.set_waveform_low(swatch(&s.view.waveform_low, &low));
        w.set_waveform_mid(swatch(&s.view.waveform_mid, &mid));
        w.set_waveform_high(swatch(&s.view.waveform_high, &high));
        w.set_phrases(s.view.phrases);
        w.set_tooltips(s.view.tooltips);
        w.set_club_other_beat(s.view.club_other_beat);
        w.set_incoming_overlay(s.view.incoming_overlay);
        w.set_calm_waveform(s.view.calm_waveform);
        w.set_touch_layout(s.view.touch_layout);
        {
            let st = app.state.borrow();
            w.set_low_cpu(crate::low_cpu::active(&st.settings, &st.config));
            w.set_low_cpu_locked(st.config.lite);
        }
        w.set_phrases_overview(s.view.phrases_overview);
        w.set_phrase_types(index_of(
            &crate::settings::PHRASE_TYPES,
            &s.view.phrase_types.as_str(),
        ));
        w.set_zoom_span(index_of(&ZOOM_SPANS, &s.view.zoom_span));
        w.set_font_size(index_of(&FONT_SIZES, &s.browser.font_size));
        w.set_line_spacing(index_of(&LINE_SPACINGS, &s.browser.line_spacing.as_str()));
        // Controller > Decks and Mixer.
        w.set_tempo_range(index_of(&TEMPO_RANGES, &s.deck.tempo_range.as_str()));
        w.set_deck_quantize(s.deck.quantize);
        w.set_jog_mode(index_of(&JOG_MODES, &s.deck.jog_mode.as_str()));
        w.set_sync_mode(index_of(
            &crate::settings::SYNC_MODES,
            &s.deck.sync_mode.as_str(),
        ));
        w.set_auto_cue(s.deck.auto_cue);
        w.set_lock_load(s.perform.lock_load);
        w.set_lock_delete(s.perform.lock_delete);
        w.set_lock_grid(s.perform.lock_grid);
        w.set_eq_mode(index_of(&EQ_MODES, &s.mixer.eq_mode.as_str()));
        w.set_fader_curve(index_of(&FADER_CURVES, &s.mixer.fader_curve.as_str()));
        w.set_crossfader_curve(index_of(
            &CROSSFADER_CURVES,
            &s.mixer.crossfader_curve.as_str(),
        ));
        w.set_auto_gain(s.mixer.auto_gain);
        let slot = |i: usize| {
            crate::fx::channel_fx_index(
                s.perform
                    .channel_fx_slots
                    .get(i)
                    .map(String::as_str)
                    .unwrap_or(crate::settings::CHANNEL_FX_SLOTS[i]),
            ) as i32
        };
        w.set_channel_fx_1(slot(0));
        w.set_channel_fx_2(slot(1));
        w.set_channel_fx_3(slot(2));
        w.set_channel_fx_4(slot(3));
        // Analysis.
        let (ranges, selected) = bpm_choices((s.analysis.bpm_min, s.analysis.bpm_max));
        w.set_bpm_options(strings(
            ranges.iter().map(|(a, b)| format!("{a}–{b}")).collect(),
        ));
        w.set_bpm_range(selected);
        w.set_detect_key(s.analysis.detect_key);
        w.set_detect_phrases(s.analysis.detect_phrases);
        w.set_auto_analyse(s.analysis.auto_analyse);
        w.set_auto_cues(s.analysis.auto_cues);
        // Controller.
        let mut controllers: Vec<String> = Vec::new();
        if let Some(n) = app.controller.borrow().name.clone() {
            controllers.push(od_i18n::trf("{} — connected", &[&n]));
        }
        if let Ok(ports) = od_controller::io::list_ports() {
            controllers.extend(
                ports
                    .inputs
                    .into_iter()
                    .map(|p| od_i18n::trf("MIDI input: {}", &[&p])),
            );
        }
        w.set_controllers(strings(controllers));
        w.set_mappings(strings(crate::controller::mapping_names()));
        w.set_mapping_file(s.controller.mapping_file.clone().into());
        w.set_mapping_pending(s.controller.mapping_file != started.controller.mapping_file);
        // Self-test: the mappings, the connected controller's chosen.
        if app.prefs.borrow().midi.test_mappings.is_empty() {
            let list = crate::controller::test_mappings(app);
            let connected = crate::controller::connected_id(app);
            let index = connected
                .and_then(|id| list.iter().position(|m| m.file.device.id == id))
                .unwrap_or(0);
            let mut p = app.prefs.borrow_mut();
            p.midi.test_mappings = list;
            p.midi.select_test(index);
        }
        // MIDI monitor / learn.
        {
            use crate::midi_tools as mt;
            let p = app.prefs.borrow();
            let m = &p.midi;
            w.set_midi_monitor(m.monitoring);
            w.set_midi_lines(strings(m.lines.iter().cloned().collect()));
            w.set_learn_active(m.learning);
            w.set_learn_actions(strings(
                od_controller::templates::ACTION_NAMES
                    .iter()
                    .map(|a| a.to_string())
                    .collect(),
            ));
            w.set_learn_action(m.action as i32);
            w.set_learn_deck(m.deck as i32);
            w.set_learn_number(m.number as i32);
            w.set_learn_result(
                m.suggestion
                    .as_ref()
                    .map(mt::describe)
                    .unwrap_or_default()
                    .into(),
            );
            w.set_learn_entry(m.entry().unwrap_or_default().into());
            w.set_learn_file(learn_file(&st).display().to_string().into());
            w.set_test_mappings(strings(
                m.test_mappings
                    .iter()
                    .map(|m| m.file.device.name.clone())
                    .collect(),
            ));
            w.set_test_mapping(m.test_index as i32);
            w.set_test_active(m.testing);
            w.set_test_flashing(m.flashing);
            let rows: Vec<crate::SelfTestRow> = m
                .selftest
                .as_ref()
                .map(|t| {
                    t.controls
                        .iter()
                        .map(|c| crate::SelfTestRow {
                            name: c.name.clone().into(),
                            status: c.status.id().into(),
                            seen: c.seen,
                        })
                        .collect()
                })
                .unwrap_or_default();
            w.set_test_seen(rows.iter().filter(|r| r.seen).count() as i32);
            w.set_test_lights(m.selftest.as_ref().map_or(0, |t| t.lights()) as i32);
            w.set_test_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
        }
        // Recording.
        w.set_rec_format(index_of(
            &["wav", "flac", "wav+mp3"],
            &s.recording.format.as_str(),
        ));
        w.set_rec_folder(s.recordings_dir().display().to_string().into());
        w.set_auto_split(s.recording.auto_split);
        w.set_silence_start(s.recording.silence_start);
        w.set_silence_stop(s.recording.silence_stop);
        w.set_rec_voice(s.recording.voice);
        w.set_rec_pattern(s.recording.name_pattern.clone().into());
        w.set_rec_example(
            crate::recorder::recording_name(&s.recording.name_pattern, "2026-11-07T21:30:00Z", 1)
                .into(),
        );
        w.set_rec_gain_options(strings(
            REC_GAINS
                .iter()
                .map(|g| {
                    if *g == 0.0 {
                        "0 dB".to_string()
                    } else {
                        format!("{g:+} dB")
                    }
                })
                .collect(),
        ));
        w.set_rec_gain(index_of(&REC_GAINS, &s.recording.gain_db));
        w.set_rec_note(
            match s.recording.format.as_str() {
                "wav" => "",
                _ => od_i18n::tr("Recorded as WAV, then encoded when the recording stops."),
            }
            .into(),
        );
        // Advanced.
        w.set_library_path(st.config.library_path.display().to_string().into());
        w.set_library_pending(
            GlobalConfig::load()
                .library
                .is_some_and(|p| p != st.config.library_path),
        );
        let backups = st.lib.backups().unwrap_or_default();
        w.set_backups_text(
            match backups.first() {
                Some(b) => od_i18n::trf(
                    "{} backups · newest {}",
                    &[
                        &backups.len(),
                        &b.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ],
                ),
                None => od_i18n::tr("No backups yet").to_string(),
            }
            .into(),
        );
        w.set_backup_on_start(s.advanced.backup_on_start);
        w.set_update_auto(s.update.auto_check);
        w.set_update_prereleases(s.update.prereleases);
    });
    drop(st);
    refresh_updates(app);
    refresh_stems(app);
    refresh_keys(app);
}

/// The mapping file learned controls are written to: the own mapping
/// file, else `mappings/learned.toml` next to the library.
fn learn_file(st: &crate::state::AppState) -> PathBuf {
    let own = &st.settings.controller.mapping_file;
    if own.is_empty() {
        crate::midi_tools::default_learn_file(&st.config.library_path)
    } else {
        PathBuf::from(own)
    }
}

/// Starts or stops polling the MIDI monitor.
fn midi_stream(app: &Rc<App>) {
    {
        let mut p = app.prefs.borrow_mut();
        if p.midi.monitor.is_none() {
            p.midi.monitor = crate::controller::monitor(app);
        }
        if p.midi.monitor.is_none() && (p.midi.monitoring || p.midi.learning || p.midi.testing) {
            drop(p);
            app.status("No controller layer running — connect a controller and restart");
        }
    }
    let run = {
        let p = app.prefs.borrow();
        p.midi.monitoring || p.midi.learning || p.midi.testing
    };
    let weak = Rc::downgrade(app);
    let p = app.prefs.borrow();
    if run && !p.midi_timer.running() {
        p.midi_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(60),
            move || {
                let Some(a) = weak.upgrade() else { return };
                let changed = a.prefs.borrow_mut().midi.poll();
                if changed {
                    refresh(&a);
                }
            },
        );
    } else if !run {
        p.midi_timer.stop();
    }
}

/// Self-test: every LED of the chosen mapping on for two seconds, then
/// back to what the decks show.
fn flash_leds(app: &Rc<App>) {
    let id = {
        let p = app.prefs.borrow();
        if p.midi.flashing {
            return;
        }
        p.midi.selftest.as_ref().map(|t| t.mapping().file.device.id.clone())
    };
    let Some(id) = id else { return };
    if crate::controller::connected_id(app).as_deref() != Some(id.as_str()) {
        app.status("Connect this controller to flash its LEDs");
    }
    crate::controller::light_all(app, &id, true);
    app.prefs.borrow_mut().midi.flashing = true;
    let weak = Rc::downgrade(app);
    slint::Timer::single_shot(std::time::Duration::from_secs(2), move || {
        let Some(a) = weak.upgrade() else { return };
        crate::controller::light_all(&a, &id, false);
        a.prefs.borrow_mut().midi.flashing = false;
        refresh(&a);
    });
}

/// Controller page tools: the MIDI monitor and MIDI learn.
pub(crate) fn midi_act(app: &Rc<App>, what: &str) {
    match what {
        "midi.on" | "midi.off" => app
            .prefs
            .borrow_mut()
            .midi
            .set_monitoring(what == "midi.on"),
        "midi.clear" => app.prefs.borrow_mut().midi.lines.clear(),
        "test.start" => app.prefs.borrow_mut().midi.start_test(),
        "test.stop" => app.prefs.borrow_mut().midi.stop_test(),
        "test.flash" => flash_leds(app),
        "learn.start" => app.prefs.borrow_mut().midi.start_learn(),
        "learn.stop" => app.prefs.borrow_mut().midi.stop_learn(),
        "learn.save" => {
            let (entry, port) = {
                let p = app.prefs.borrow();
                (p.midi.entry(), p.midi.learn_port.clone())
            };
            let Some(entry) = entry else {
                app.status("Learn a control first");
                return;
            };
            let (path, own) = {
                let st = app.state.borrow();
                (learn_file(&st), st.settings.controller.mapping_file.clone())
            };
            match crate::midi_tools::save_entry(&path, &port, &entry) {
                Ok(()) => {
                    if own.is_empty() {
                        let f = path.display().to_string();
                        change(app, |s| s.controller.mapping_file = f.clone());
                    }
                    app.prefs.borrow_mut().midi.stop_learn();
                    app.status(od_i18n::trf(
                        "Control added to {} — used from the next start",
                        &[&path.display()],
                    ));
                }
                Err(e) => app.status(od_i18n::trf("The control could not be added: {}", &[&e])),
            }
        }
        "setup.open" => {
            crate::controller_setup::open(app);
        }
        _ => tracing::warn!(what, "unknown controller tool action"),
    }
    midi_stream(app);
    crate::controller::refresh_unmapped(app);
    refresh(app);
}

/// Analysis > Stems: the local model state and remote GPU configuration.
pub(crate) fn refresh_stems(app: &App) {
    let view = crate::stems_model::current_prefs_view(app);
    let (remote_selected, remote_url) = {
        let st = app.state.borrow();
        (
            st.settings.analysis.remote_stems_selected(),
            st.settings.analysis.stems_remote_url.clone(),
        )
    };
    let has_token = crate::stems_remote::has_token();
    let (remote_state, remote_status) = if remote_url.trim().is_empty() {
        ("needs-setup", od_i18n::tr("Enter a Remote Stems URL and click SAVE"))
    } else if !has_token {
        ("needs-setup", od_i18n::tr("URL saved — enter token or click TEST"))
    } else {
        ("idle", od_i18n::tr("Configured — click TEST to verify connection"))
    };
    with_window(app, |w| {
        w.set_stems_state(view.state.into());
        w.set_stems_status(view.text.into());
        w.set_stems_help(view.help);
        w.set_stems_backend(if remote_selected { 1 } else { 0 });
        w.set_stems_remote_url(remote_url.into());
        w.set_stems_remote_has_token(has_token);
        w.set_stems_remote_state(remote_state.into());
        w.set_stems_remote_status(remote_status.into());
    });
}

/// Advanced > Updates: the version and when it was last checked.
pub(crate) fn refresh_updates(app: &App) {
    let text = crate::update::last_checked_text(app);
    with_window(app, |w| w.set_update_status(text.into()));
}

/// Rows of the Keyboard page: matching actions under group headers.
pub(crate) fn key_rows(keymap: &keymap::Keymap, search: &str) -> Vec<KeyRow> {
    let platform = keymap.platform();
    let q = search.trim().to_lowercase();
    let mut rows = Vec::new();
    let mut group: Option<Group> = None;
    for a in keymap::registry() {
        let bindings: Vec<String> = keymap
            .bindings(&a.id)
            .iter()
            .map(|c| c.display(platform))
            .collect();
        let binding = bindings.join("  ·  ");
        let title = a.title();
        if !q.is_empty()
            && !title.to_lowercase().contains(&q)
            && !a.id.contains(&q)
            && !binding.to_lowercase().contains(&q)
        {
            continue;
        }
        if group != Some(a.group) {
            group = Some(a.group);
            rows.push(KeyRow {
                title: group_title(a.group).to_uppercase().into(),
                header: true,
                ..Default::default()
            });
        }
        let scope = match a.context {
            keymap::Context::Global => "",
            keymap::Context::Prepare => od_i18n::tr("PREPARE"),
            keymap::Context::Perform => od_i18n::tr("PERFORM"),
            keymap::Context::GridEdit => od_i18n::tr("EDIT GRID"),
        };
        rows.push(KeyRow {
            id: a.id.clone().into(),
            title: title.into(),
            binding: binding.into(),
            scope: scope.into(),
            custom: !keymap.is_default(&a.id),
            header: false,
        });
    }
    rows
}

fn group_title(g: Group) -> String {
    match g {
        Group::Deck(n) => od_i18n::trf("Deck {}", &[&n]),
        g => od_i18n::tr(&g.title()).to_string(),
    }
}

fn refresh_keys(app: &App) {
    let p = app.prefs.borrow();
    let st = app.state.borrow();
    let rows = key_rows(&st.keymap, &p.search);
    with_window(app, |w| {
        w.set_key_rows(model(rows));
        w.set_key_count(keymap::registry().len() as i32);
        w.set_recording_id(p.recording.clone().unwrap_or_default().into());
        w.set_key_selected(p.selected.clone().unwrap_or_default().into());
        w.set_key_message(p.message.clone().into());
        w.set_key_conflict(p.pending.is_some());
    });
}

fn set_message(app: &App, m: String) {
    app.prefs.borrow_mut().message = m;
    refresh_keys(app);
}

/// A key press in the Preferences window: records a binding, or closes the
/// window on Esc / ⌘W.
fn key_event(app: &App, text: &str, control: bool, meta: bool, alt: bool, shift: bool) -> bool {
    let layout = app.prefs.borrow().layout;
    let Some(chord) = Chord::from_event(text, control, meta, alt, shift, layout) else {
        return false;
    };
    let plain = chord.mods == keymap::Mods::default();
    let recording = app.prefs.borrow().recording.clone();
    if let Some(id) = recording {
        app.prefs.borrow_mut().recording = None;
        if plain && chord.key == "Escape" {
            set_message(app, String::new());
            return true;
        }
        if plain && (chord.key == "Backspace" || chord.key == "Delete") {
            clear_binding(app, &id);
            return true;
        }
        record(app, &id, chord);
        return true;
    }
    // A conflict waits: Return replaces, Esc cancels.
    if plain
        && app.prefs.borrow().pending.is_some()
        && (chord.key == "Return" || chord.key == "Escape")
    {
        act(
            app,
            if chord.key == "Return" {
                "keys.replace"
            } else {
                "keys.cancel"
            },
        );
        return true;
    }
    let primary_only = chord.mods
        == keymap::Mods {
            primary: true,
            ..Default::default()
        };
    if (plain && chord.key == "Escape") || (primary_only && chord.key == "W") {
        close(app);
        return true;
    }
    let page = with_page(app);
    // ← → walk the categories.
    if plain && (chord.key == "Left" || chord.key == "Right") {
        let i = PAGES.iter().position(|p| *p == page).unwrap_or(0);
        let next = if chord.key == "Left" {
            (i + PAGES.len() - 1) % PAGES.len()
        } else {
            (i + 1) % PAGES.len()
        };
        select_page(app, PAGES[next]);
        return true;
    }
    // Keyboard page: ↑ ↓ pick an action, Return records, Backspace clears.
    if page == "keyboard" && plain {
        match chord.key.as_str() {
            "Up" | "Down" => {
                step_selected(app, chord.key == "Down");
                return true;
            }
            "Return" | "Space" => {
                let sel = app.prefs.borrow().selected.clone();
                if let Some(id) = sel {
                    start_recording(app, &id);
                }
                return true;
            }
            "Backspace" | "Delete" => {
                let sel = app.prefs.borrow().selected.clone();
                if let Some(id) = sel {
                    clear_binding(app, &id);
                }
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Moves the Keyboard page selection and keeps it in view.
fn step_selected(app: &App, down: bool) {
    let rows = {
        let st = app.state.borrow();
        key_rows(&st.keymap, &app.prefs.borrow().search)
    };
    let ids: Vec<&str> = rows
        .iter()
        .filter(|r| !r.header)
        .map(|r| r.id.as_str())
        .collect();
    if ids.is_empty() {
        return;
    }
    let cur = app.prefs.borrow().selected.clone();
    let i = cur.and_then(|c| ids.iter().position(|x| *x == c));
    let next = match i {
        None => 0,
        Some(i) if down => (i + 1).min(ids.len() - 1),
        Some(i) => i.saturating_sub(1),
    };
    let id = ids[next].to_string();
    // Row offsets: headers 36 px, actions 28 px.
    let mut y = 0.0f32;
    for r in &rows {
        if r.id.as_str() == id {
            break;
        }
        y += if r.header { 36.0 } else { 28.0 };
    }
    app.prefs.borrow_mut().selected = Some(id);
    with_window(app, |w| {
        // Keep a margin for the message line that recording may add.
        let view = (w.get_key_view_height() - 40.0).max(28.0);
        let top = -w.get_key_scroll();
        if y < top {
            w.set_key_scroll(-(y - if next == 0 { 36.0 } else { 0.0 }).max(0.0));
        } else if y + 28.0 > top + view {
            w.set_key_scroll(-(y + 28.0 - view));
        }
    });
    refresh_keys(app);
}

fn start_recording(app: &App, id: &str) {
    {
        let mut p = app.prefs.borrow_mut();
        p.recording = Some(id.to_string());
        p.selected = Some(id.to_string());
        p.pending = None;
    }
    let title = keymap::action(id).map(|x| x.title()).unwrap_or_default();
    set_message(app, od_i18n::trf("Press the new keys for {}", &[&title]));
}

pub(crate) const PAGES: [&str; 10] = [
    "audio",
    "view",
    "analysis",
    "controller",
    "keyboard",
    "recording",
    "advanced",
    "soulseek",
    "beatport",
    "spotify",
];

/// Words that find each page in the preferences search (English and
/// German, lower case).
const PAGE_TERMS: &[(&str, &[&str])] = &[
    (
        "audio",
        &[
            "audio",
            "output",
            "device",
            "buffer",
            "latency",
            "sample rate",
            "headphone",
            "routing",
            "external mixer",
            "split",
            "midi clock",
            "clock",
            "ausgang",
            "gerät",
            "puffer",
            "kopfhörer",
            "abtastrate",
            "externes mischpult",
            "takt",
        ],
    ),
    (
        "view",
        &[
            "view",
            "language",
            "tooltip",
            "text size",
            "font",
            "line",
            "appearance",
            "theme",
            "palette",
            "tema",
            "paleta",
            "dark",
            "light",
            "phrase",
            "waveform",
            "zoom",
            "bar counter",
            "remaining",
            "tempo",
            "colour",
            "color",
            "contrast",
            "motion",
            "cpu",
            "processor",
            "scale",
            "ansicht",
            "sprache",
            "idioma",
            "español",
            "vista",
            "schrift",
            "zeilen",
            "darstellung",
            "wellenform",
            "farbe",
            "kontrast",
            "skalierung",
            "prozessor",
            "rechenlast",
        ],
    ),
    (
        "analysis",
        &[
            "analysis",
            "ai",
            "tags",
            "tag",
            "cleaner",
            "discogs",
            "musicbrainz",
            "artwork",
            "cover",
            "ollama",
            "openai",
            "claude",
            "opencode",
            "cursor",
            "metadata",
            "metadatos",
            "caratula",
            "carátula",
            "analyse",
            "bpm",
            "key",
            "notation",
            "camelot",
            "phrase detection",
            "tonart",
            "analyse",
        ],
    ),
    (
        "controller",
        &[
            "controller",
            "midi",
            "self-test",
            "selbsttest",
            "led",
            "learn",
            "tempo range",
            "quantize",
            "sync",
            "jog",
            "auto cue",
            "eq",
            "fader",
            "crossfader",
            "gain",
            "mapping",
            "quantisier",
            "regler",
        ],
    ),
    (
        "keyboard",
        &[
            "keyboard",
            "shortcut",
            "key binding",
            "keys",
            "tastatur",
            "kürzel",
            "tasten",
        ],
    ),
    (
        "recording",
        &[
            "recording",
            "record",
            "format",
            "flac",
            "mp3",
            "silence",
            "split",
            "aufnahme",
            "stille",
        ],
    ),
    (
        "advanced",
        &[
            "advanced",
            "library",
            "backup",
            "update",
            "relocate",
            "moved",
            "consolidate",
            "rekordbox",
            "erweitert",
            "bibliothek",
            "sicherung",
            "verschob",
            "zusammenführ",
        ],
    ),
    (
        "soulseek",
        &[
            "soulseek",
            "slsk",
            "daemon",
            "downloads",
            "descargas",
            "socket",
            "peer",
        ],
    ),
    (
        "beatport",
        &[
            "beatport",
            "catalogue",
            "catalog",
            "charts",
            "account",
            "cuenta",
            "sesion",
            "sesión",
            "token",
        ],
    ),
    ("spotify", &["spotify", "liked", "client id"]),
];

/// The page a search text points to (first match in page order).
pub(crate) fn page_for_search(text: &str) -> Option<&'static str> {
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    PAGE_TERMS
        .iter()
        .find(|(_, terms)| {
            terms
                .iter()
                .any(|w| w.contains(t.as_str()) || t.contains(w))
        })
        .map(|(p, _)| *p)
}

/// Documentation screenshots: Preferences on `page`, scrolled to `y`.
pub(crate) fn demo_page(app: &App, page: &str, y: f32) {
    select_page(app, page);
    refresh(app);
    with_window(app, |w| {
        w.set_controller_scroll(-y);
        w.set_view_scroll(-y);
        w.window().set_size(slint::LogicalSize::new(1440.0, 900.0));
    });
}

fn select_page(app: &App, page: &str) {
    app.prefs.borrow_mut().recording = None;
    with_window(app, |w| w.set_page(page.into()));
    refresh(app);
    // The Beatport page renews a stored token when it opens: that is how a
    // session that expired is found out.
    if page == "beatport" {
        crate::beatport::opened(app);
    }
    // The Spotify page picks up a stored session, to show whose it is.
    if page == "spotify" {
        crate::spotify::resume(app);
    }
}

/// Binds `chord` to `id`, or asks before taking it from another action.
fn record(app: &App, id: &str, chord: Chord) {
    let platform = Platform::current();
    let Some(action) = keymap::action(id) else {
        return;
    };
    let conflicts = app.state.borrow().keymap.conflicts(id, &chord);
    if conflicts.is_empty() {
        {
            let mut st = app.state.borrow_mut();
            st.keymap.set(id, vec![chord.clone()]);
            st.save_keymap();
        }
        set_message(
            app,
            od_i18n::trf("{} now on {}", &[&action.title(), &chord.display(platform)]),
        );
    } else {
        let names: Vec<String> = conflicts
            .iter()
            .map(|a| format!("“{}”", a.title()))
            .collect();
        app.prefs.borrow_mut().pending = Some((id.to_string(), chord.clone()));
        set_message(
            app,
            od_i18n::trf(
                "{} is already used by {}. Replace it there?",
                &[&chord.display(platform), &names.join(", ")],
            ),
        );
    }
}

fn clear_binding(app: &App, id: &str) {
    {
        let mut st = app.state.borrow_mut();
        st.keymap.set(id, Vec::new());
        st.save_keymap();
    }
    let title = keymap::action(id).map(|a| a.title()).unwrap_or_default();
    set_message(app, od_i18n::trf("{} has no key now", &[&title]));
}

/// Applies everything that can change live; the rest shows "applies after
/// restart".
/// A made-up bar of house music for the waveform preview: a kick on each
/// beat, a bass line between, hats on the offbeats and a breakdown at the
/// end (the colours show every band).
pub(crate) fn preview_waveform() -> od_core::Waveform {
    let columns = (0..480)
        .map(|i| {
            let beat = (i % 30) as f32 / 30.0;
            let kick = (1.0 - beat * 4.0).max(0.0);
            let off = ((i + 15) % 30) as f32 / 30.0;
            let hat = (1.0 - off * 8.0).max(0.0);
            let breakdown = if i > 360 { 0.35 } else { 1.0 };
            let low = (40.0 + 200.0 * kick) * breakdown;
            let mid = 70.0 + 60.0 * ((i as f32 * 0.21).sin() * 0.5 + 0.5);
            let high = (30.0 + 160.0 * hat) * (2.0 - breakdown).min(1.0);
            let peak = low.max(mid).max(high);
            od_core::WaveformColumn { low: low as u8, mid: mid as u8, high: high as u8, peak: peak.min(255.0) as u8 }
        })
        .collect();
    od_core::Waveform { columns_per_second: 120.0, columns }
}

pub(crate) fn refresh_live(app: &App) {
    apply_live(app);
    refresh(app);
}

fn apply_live(app: &App) {
    let (settings, lite) = {
        let st = app.state.borrow();
        (st.settings.clone(), st.config.lite)
    };
    shell::apply_language(&settings.language());
    shell::apply_theme(&app.ui.global::<crate::Theme>(), &settings, lite);
    // The BPM range shows where tracks are analysed.
    app.ui.set_bpm_range_text(
        shell::bpm_range_text(settings.analysis.bpm_min, settings.analysis.bpm_max).into(),
    );
    crate::perform_lock::apply_settings(app);
    crate::booth::apply_theme(app);
    with_window(app, |w| {
        shell::apply_theme(&w.global::<crate::Theme>(), &settings, lite)
    });
    let lighting = app
        .lighting_window
        .borrow()
        .as_ref()
        .map(|w| w.clone_strong());
    if let Some(w) = lighting {
        shell::apply_theme(&w.global::<crate::Theme>(), &settings, lite);
    }
    app.ui
        .global::<crate::TooltipState>()
        .set_enabled(settings.view.tooltips);
    with_window(app, |w| {
        w.global::<crate::TooltipState>()
            .set_enabled(settings.view.tooltips)
    });
    app.ui
        .global::<crate::Club>()
        .set_show_other_beat(settings.view.club_other_beat);
    app.ui.set_show_phrases(settings.view.phrases);
    app.ui
        .set_show_phrases_overview(settings.view.phrases_overview);
    app.ui
        .global::<crate::DeckTime>()
        .set_mode(settings.view.deck_time.clone().into());
    crate::player::refresh_detail(app);
    shell::apply_browser_style(&app.ui, &settings, app.state.borrow().config.kiosk || settings.view.touch_layout);
    crate::gig::apply(app);
    crate::recorder::apply_gain(app);
    {
        let mut c = app
            .analysis
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let requested = std::mem::take(&mut c.requested);
        *c = analysis_control(&settings, lite);
        c.requested = requested;
    }
    let _ = app.analysis.wake.send(());
    crate::low_cpu::apply(app);
    crate::engine::show_message(app);
    app.ui
        .set_ground_texture(crate::render::ground_texture());
    app.refresh_all();
    crate::decks::refresh_analysis(app);
}

fn change(app: &App, f: impl Fn(&mut Settings)) {
    app.state.borrow_mut().change_settings(f);
    store_stick_settings(app);
    apply_live(app);
    refresh(app);
}

/// The list's row density button: compact → normal → roomy → compact.
pub(crate) fn cycle_line_spacing(app: &App) {
    change(app, |s| {
        let i = LINE_SPACINGS
            .iter()
            .position(|l| *l == s.browser.line_spacing)
            .unwrap_or(1);
        s.browser.line_spacing = LINE_SPACINGS[(i + 1) % LINE_SPACINGS.len()].to_string();
    });
}

/// Keeps the player preferences that sticks carry (`MYSETTING.DAT`, written
/// by the Club player USB sync) in step with the settings.
pub(crate) fn store_stick_settings(app: &App) {
    let mut st = app.state.borrow_mut();
    let json = crate::settings::stick_player_settings(&st.settings);
    if st
        .lib
        .meta(od_devices::club_usb::MYSETTING_META)
        .ok()
        .flatten()
        .as_deref()
        != Some(json.as_str())
    {
        let _ = st.lib.set_meta(od_devices::club_usb::MYSETTING_META, &json);
    }
}

/// Applies settings changed outside the window (an import) everywhere.
pub(crate) fn apply_all(app: &App) {
    apply_live(app);
    apply_engine_settings(app);
    refresh(app);
}

/// A deck or mixer setting: stored, then sent to the running engine.
/// The crossfader curve from the mixer's curve key or a mapping.
pub(crate) fn set_crossfader_curve(app: &App, curve: &str) {
    let curve = curve.to_string();
    change_engine(app, "mixer.crossfader-curve", move |s| {
        s.mixer.crossfader_curve = curve.clone()
    });
}

fn change_engine(app: &App, key: &str, f: impl Fn(&mut Settings)) {
    change(app, f);
    apply_engine_key(app, key);
}

/// Shows a new waveform style or new band colours at once.
pub(crate) fn redraw_waveforms(app: &App) {
    crate::decks::redraw_overviews(app);
    crate::player::refresh_detail(app);
    crate::player::invalidate_detail(app);
}

fn choose(app: &App, key: &str, i: i32) {
    let i = i.max(0) as usize;
    match key {
        "audio.device" => {
            let name = if i == 0 {
                String::new()
            } else {
                app.prefs
                    .borrow()
                    .devices
                    .get(i - 1)
                    .cloned()
                    .unwrap_or_default()
            };
            if i > 0 && name.is_empty() {
                return; // the "not connected" entry: keep it
            }
            change(app, |s| s.audio.device = name.clone());
            crate::audio_health::apply_settings(app);
        }
        "audio.buffer" => {
            change(app, |s| s.audio.buffer = BUFFER_SIZES.get(i).copied().unwrap_or(0));
            crate::audio_health::apply_settings(app);
        }
        "audio.rate" => change(app, |s| {
            s.audio.sample_rate = SAMPLE_RATES.get(i).copied().unwrap_or(0)
        }),
        "audio.headphones" => {
            change(app, |s| {
                s.audio.headphones = ["auto", "12", "34", "56", "78", "off"]
                    .get(i)
                    .unwrap_or(&"auto")
                    .to_string()
            });
            crate::audio_health::apply_settings(app);
        }
        "audio.master" => {
            change(app, |s| {
                s.audio.master = ["12", "34", "56", "78", "off"].get(i).unwrap_or(&"12").to_string()
            });
            crate::audio_health::apply_settings(app);
        }
        "audio.cue-device" => {
            let name = if i == 0 {
                String::new()
            } else {
                app.prefs.borrow().devices.get(i - 1).cloned().unwrap_or_default()
            };
            if i > 0 && name.is_empty() {
                return; // the "not connected" entry: keep it
            }
            change(app, |s| s.audio.cue_device = name.clone());
            crate::audio_health::apply_settings(app);
        }
        "audio.mixer" => {
            change(app, |s| s.audio.mixer = if i == 1 { "external" } else { "internal" }.into());
            apply_routing_engine(app);
            crate::audio_health::apply_settings(app);
        }
        "audio.clock" => {
            let name = if i == 0 {
                String::new()
            } else {
                app.prefs.borrow().clock_ports.get(i - 1).cloned().unwrap_or_default()
            };
            if i > 0 && name.is_empty() {
                return;
            }
            change(app, |s| s.audio.clock_out = name.clone());
            crate::routing::apply_clock(app);
            refresh(app);
        }
        k if k.starts_with("audio.deck") => {
            let Some(d) = k["audio.deck".len()..].parse::<usize>().ok().filter(|d| (1..=od_engine::MAX_DECKS).contains(d)) else {
                return;
            };
            change(app, |s| {
                s.audio.deck_outputs.resize(od_engine::MAX_DECKS, "off".into());
                s.audio.deck_outputs[d - 1] = ["12", "34", "56", "78", "off"].get(i).unwrap_or(&"off").to_string();
            });
            crate::routing::refresh_mixer(app);
            crate::audio_health::apply_settings(app);
        }
        "view.language" => change(app, |s| {
            s.view.language = ["", "en", "de", "es"].get(i).unwrap_or(&"").to_string()
        }),
        "view.notation" => change(app, |s| {
            s.view.key_notation = ["camelot", "openkey", "musical"]
                .get(i)
                .unwrap_or(&"camelot")
                .to_string()
        }),
        "view.deck-layout" => {
            crate::deck_layout::set_level(app, ["simple", "standard", "full"].get(i).unwrap_or(&"standard"));
            refresh(app);
        }
        "view.scale" => change(app, |s| {
            s.view.scale = SCALES.get(i).copied().unwrap_or(1.0)
        }),
        "view.deck-time" => change(app, |s| {
            s.view.deck_time = crate::settings::DECK_TIMES
                .get(i)
                .unwrap_or(&"tempo")
                .to_string()
        }),
        "view.bar-counter" => change(app, |s| {
            s.view.bar_counter = crate::settings::BAR_COUNTERS
                .get(i)
                .unwrap_or(&"to-phrase")
                .to_string()
        }),
        "view.appearance" => {
            crate::appearance::set(app, crate::settings::APPEARANCES.get(i).unwrap_or(&"dark"));
            return;
        }
        "view.theme" => {
            change(app, |s| {
                s.view.theme = crate::palette::IDS
                    .get(i)
                    .copied()
                    .unwrap_or(crate::palette::DEFAULT)
                    .to_string()
            });
            redraw_waveforms(app);
        }
        "view.waveform" => {
            change(app, |s| {
                s.view.waveform = ["3band", "mono", "rgb"]
                    .get(i)
                    .unwrap_or(&"3band")
                    .to_string()
            });
            redraw_waveforms(app);
        }
        "view.waveform-low" | "view.waveform-mid" | "view.waveform-high" => {
            let Some(hex) = crate::settings::WAVEFORM_SWATCHES.get(i) else {
                return;
            };
            change(app, |s| match key {
                "view.waveform-low" => s.view.waveform_low = hex.to_string(),
                "view.waveform-mid" => s.view.waveform_mid = hex.to_string(),
                _ => s.view.waveform_high = hex.to_string(),
            });
            redraw_waveforms(app);
        }
        "view.waveform-reset" => {
            change(app, |s| {
                s.view.waveform_low.clear();
                s.view.waveform_mid.clear();
                s.view.waveform_high.clear();
            });
            redraw_waveforms(app);
        }
        "view.phrase-types" => change(app, |s| {
            s.view.phrase_types = crate::settings::PHRASE_TYPES
                .get(i)
                .unwrap_or(&"names")
                .to_string()
        }),
        "analysis.bpm" => {
            let stored = {
                let st = app.state.borrow();
                (st.settings.analysis.bpm_min, st.settings.analysis.bpm_max)
            };
            let (a, b) = bpm_choices(stored).0.get(i).copied().unwrap_or(BPM_RANGES[0]);
            change(app, |s| {
                s.analysis.bpm_min = a;
                s.analysis.bpm_max = b;
            })
        }
        "rec.format" => change(app, |s| {
            s.recording.format = ["wav", "flac", "wav+mp3"]
                .get(i)
                .unwrap_or(&"wav")
                .to_string()
        }),
        "rec.gain" => change(app, |s| {
            s.recording.gain_db = REC_GAINS.get(i).copied().unwrap_or(0.0)
        }),
        "view.zoom" => {
            change(app, |s| {
                s.view.zoom_span = ZOOM_SPANS.get(i).copied().unwrap_or(8.0);
                // Choosing a starting zoom replaces the level last left on
                // the waveforms.
                s.view.deck_zoom = None;
                s.view.player_zoom = 0;
            });
            let zoom = default_deck_zoom(&app.state.borrow().settings);
            app.decks.borrow_mut().zoom = [zoom; crate::decks::DECKS];
            app.state.borrow_mut().player.zoom = 0;
        }
        "view.font-size" => change(app, |s| {
            s.browser.font_size = FONT_SIZES.get(i).copied().unwrap_or(14)
        }),
        "view.line-spacing" => change(app, |s| {
            s.browser.line_spacing = LINE_SPACINGS.get(i).unwrap_or(&"normal").to_string()
        }),
        // A new default range applies to every deck (their own last
        // ranges are forgotten).
        "deck.tempo-range" => change_engine(app, key, |s| {
            s.deck.tempo_range = TEMPO_RANGES.get(i).unwrap_or(&"ten").to_string();
            for m in &mut s.deck.decks {
                m.tempo_range.clear();
            }
        }),
        "deck.jog-mode" => change_engine(app, key, |s| {
            s.deck.jog_mode = JOG_MODES.get(i).unwrap_or(&"vinyl").to_string()
        }),
        "deck.sync-mode" => change_engine(app, key, |s| {
            s.deck.sync_mode = crate::settings::SYNC_MODES
                .get(i)
                .unwrap_or(&"beat")
                .to_string()
        }),
        "mixer.eq-mode" => change_engine(app, key, |s| {
            s.mixer.eq_mode = EQ_MODES.get(i).unwrap_or(&"isolator").to_string()
        }),
        "mixer.fader-curve" => change_engine(app, key, |s| {
            s.mixer.fader_curve = FADER_CURVES.get(i).unwrap_or(&"smooth").to_string()
        }),
        "mixer.channel-fx-1" | "mixer.channel-fx-2" | "mixer.channel-fx-3" | "mixer.channel-fx-4" => {
            let slot = key.as_bytes()[key.len() - 1] - b'0';
            let name = crate::settings::CHANNEL_FX
                .get(i)
                .copied()
                .unwrap_or(crate::settings::CHANNEL_FX_SLOTS[(slot as usize).saturating_sub(1).min(3)]);
            let active = {
                let p = &app.state.borrow().settings.perform;
                crate::fx::matching_channel_fx_slot(
                    &p.channel_fx,
                    &p.channel_fx_slots,
                    p.channel_fx_slot,
                ) == Some(slot)
            };
            change(app, |s| {
                s.perform.channel_fx_slots.resize(4, String::new());
                if let Some(dst) = s.perform.channel_fx_slots.get_mut((slot as usize).saturating_sub(1)) {
                    *dst = name.to_string();
                }
            });
            if active {
                crate::fx::select_channel_fx_slot(app, slot);
            }
            refresh(app);
        }
        "mixer.crossfader-curve" => {
            change_engine(app, key, |s| {
                s.mixer.crossfader_curve = CROSSFADER_CURVES
                    .get(i)
                    .unwrap_or(&"constant_power")
                    .to_string()
            });
            crate::mixer::show_curve(app);
        }
        "learn.action" => {
            app.prefs.borrow_mut().midi.action =
                i.min(od_controller::templates::ACTION_NAMES.len() - 1);
            refresh(app);
        }
        "learn.deck" => {
            app.prefs.borrow_mut().midi.deck = i.min(4) as u8;
            refresh(app);
        }
        "learn.number" => {
            app.prefs.borrow_mut().midi.number = i.min(8) as u8;
            refresh(app);
        }
        "test.mapping" => {
            let mut p = app.prefs.borrow_mut();
            let testing = p.midi.testing;
            p.midi.select_test(i);
            if testing {
                p.midi.start_test();
            }
            drop(p);
            refresh(app);
        }
        "stems.backend" => {
            change(app, |s| {
                s.analysis.stems_backend = if i == 1 { "remote" } else { "local" }.to_string();
            });
        }
        "tags.provider" => {
            if let Some(&prov) = crate::tag_cleaner::provider::AI_PROVIDERS.get(i) {
                change(app, |s| s.tag_cleaner.ai_provider = prov.to_string());
            }
        }
        _ => tracing::warn!(key, "unknown choice"),
    }
}

fn flag(app: &App, key: &str, v: bool) {
    match key {
        "view.phrases" => change(app, |s| s.view.phrases = v),
        "view.phrases-overview" => change(app, |s| s.view.phrases_overview = v),
        "view.colorblind" => change(app, |s| s.view.colorblind_safe = v),
        "view.tooltips" => change(app, |s| s.view.tooltips = v),
        "view.club-other-beat" => change(app, |s| s.view.club_other_beat = v),
        "view.incoming-overlay" => change(app, |s| s.view.incoming_overlay = v),
        "view.calm-waveform" => change(app, |s| s.view.calm_waveform = v),
        "view.touch" => {
            change(app, |s| {
                s.view.touch_layout = v;
                s.view.touch_offered = true;
            });
            crate::touch::applied(app);
        }
        "view.contrast" => change(app, |s| s.view.high_contrast = v),
        "view.motion" => change(app, |s| s.view.reduced_motion = v),
        "view.low-cpu" => {
            change(app, |s| s.view.low_cpu = v);
            app.status(if crate::low_cpu::on(app) {
                od_i18n::tr("Low-CPU mode on: fewer redraws, no decorative motion")
            } else {
                od_i18n::tr("Low-CPU mode off")
            });
        }
        "analysis.key" => change(app, |s| s.analysis.detect_key = v),
        "analysis.phrases" => change(app, |s| s.analysis.detect_phrases = v),
        "analysis.auto" => change(app, |s| s.analysis.auto_analyse = v),
        "analysis.auto-cues" => change(app, |s| s.analysis.auto_cues = v),
        "rec.split" => change(app, |s| s.recording.auto_split = v),
        "audio.split-one" => {
            change(app, |s| s.audio.split_one = v);
            if !v {
                crate::engine::send(app, Command::Mixer(MixerCommand::SetSplitCue(false)));
            }
            apply_routing_engine(app);
            crate::audio_health::apply_settings(app);
        }
        "rec.silence-stop" => change(app, |s| s.recording.silence_stop = v),
        "rec.voice" => change(app, |s| s.recording.voice = v),
        "deck.quantize" => change_engine(app, key, |s| s.deck.quantize = v),
        "deck.auto-cue" => change_engine(app, key, |s| s.deck.auto_cue = v),
        "perform.lock-load" => change(app, |s| s.perform.lock_load = v),
        "perform.lock-delete" => change(app, |s| s.perform.lock_delete = v),
        "perform.lock-grid" => change(app, |s| s.perform.lock_grid = v),
        "mixer.auto-gain" => change_engine(app, key, |s| s.mixer.auto_gain = v),
        "rec.silence" => {
            change(app, |s| s.recording.silence_start = v);
            crate::recorder::arm(app, v);
        }
        "adv.backup" => change(app, |s| s.advanced.backup_on_start = v),
        "update.auto" => change(app, |s| s.update.auto_check = v),
        "update.pre" => change(app, |s| s.update.prereleases = v),
        "tags.cleanup-junk" => change(app, |s| s.tag_cleaner.cleanup_junk = v),
        "tags.fetch-artwork" => change(app, |s| s.tag_cleaner.fetch_artwork = v),
        "tags.rename-files" => change(app, |s| s.tag_cleaner.rename_files = v),
        "tags.backup-before-write" => change(app, |s| s.tag_cleaner.backup_before_write = v),
        _ => tracing::warn!(key, "unknown flag"),
    }
}

/// A typed setting (Return in a field).
fn text(app: &App, key: &str, v: &str) {
    match key {
        "rec.pattern" => change(app, |s| s.recording.name_pattern = v.to_string()),
        "tags.model" => change(app, |s| s.tag_cleaner.ai_model = v.trim().to_string()),
        "stems.remote-url" => change(app, |s| s.analysis.stems_remote_url = v.trim().to_string()),
        "tags.base-url" => change(app, |s| s.tag_cleaner.custom_base_url = v.trim().to_string()),
        _ => tracing::warn!(key, "unknown text setting"),
    }
}

/// Shows `path` in the file manager: selected in Finder / Explorer, its
/// folder elsewhere.
pub(crate) fn reveal(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer wants `/select,"C:\a b\c.wav"` as one unquoted argument.
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let (opener, args) = if cfg!(target_os = "macos") {
            ("open", vec!["-R".to_string(), path.display().to_string()])
        } else {
            (
                "xdg-open",
                vec![path.parent().unwrap_or(path).display().to_string()],
            )
        };
        let _ = std::process::Command::new(opener).args(args).spawn();
    }
}

fn act(app: &App, what: &str) {
    match what {
        "reset-page" => {
            let page = with_page(app);
            change(app, |s| {
                let d = Settings::default();
                match page.as_str() {
                    "audio" => s.audio = d.audio.clone(),
                    "view" => {
                        s.view = d.view.clone();
                        s.browser.font_size = d.browser.font_size;
                        s.browser.line_spacing = d.browser.line_spacing.clone();
                    }
                    "analysis" => {
                        s.analysis = d.analysis.clone();
                        s.tag_cleaner = d.tag_cleaner.clone();
                    }
                    "controller" => {
                        s.controller = d.controller.clone();
                        s.deck = d.deck.clone();
                        s.mixer = d.mixer.clone();
                    }
                    "recording" => s.recording = d.recording.clone(),
                    "soulseek" => s.soulseek = d.soulseek.clone(),
                    "beatport" => {
                        // Only the identifier: the session is not a
                        // preference, and SIGN OUT is its own control.
                        s.beatport.client_id = d.beatport.client_id.clone();
                    }
                    "advanced" => {
                        s.advanced = d.advanced.clone();
                        s.update.auto_check = d.update.auto_check;
                        s.update.prereleases = d.update.prereleases;
                    }
                    _ => {}
                }
            });
            if page == "controller" {
                apply_engine_settings(app);
            }
        }
        "mapping.choose" => {
            if let Some(f) = rfd::FileDialog::new()
                .set_title(od_i18n::tr("Controller mapping file"))
                .add_filter("TOML", &["toml"])
                .pick_file()
            {
                change(app, |s| s.controller.mapping_file = f.display().to_string());
            }
        }
        "mapping.clear" => change(app, |s| s.controller.mapping_file.clear()),
        "tags.test" => refresh_tag_cleaner(app),
        "tags.clear-api-key" => {
            let mut creds = crate::tag_cleaner::creds::load();
            creds.custom_api_key.clear();
            if let Err(e) = crate::tag_cleaner::creds::save(&creds) {
                tracing::warn!(error = %e, "failed to clear custom AI API key");
            }
            refresh_tag_cleaner(app);
        }
        "tags.clear-discogs" => {
            let mut creds = crate::tag_cleaner::creds::load();
            creds.discogs_token.clear();
            if let Err(e) = crate::tag_cleaner::creds::save(&creds) {
                tracing::warn!(error = %e, "failed to clear Discogs token");
            }
            refresh_tag_cleaner(app);
        }
        "rec.folder" => {
            if let Some(d) = rfd::FileDialog::new()
                .set_title(od_i18n::tr("Folder for recordings"))
                .pick_folder()
            {
                change(app, |s| s.recording.folder = d.display().to_string());
            }
        }
        "library.choose" => {
            let picked = rfd::FileDialog::new()
                .set_title(od_i18n::tr("Library file (library.sqlite)"))
                .add_filter("SQLite", &["sqlite"])
                .pick_file();
            if let Some(f) = picked {
                let mut c = GlobalConfig::load();
                c.library = Some(f);
                match c.save() {
                    Ok(()) => app.status("Library location saved — applies after restart"),
                    Err(e) => app.status(format!("{e}")),
                }
                refresh(app);
            }
        }
        "library.show" => reveal(&app.state.borrow().config.library_path),
        "library.relocate" => app.ui.invoke_find_moved_files(),
        "library.consolidate" => app.ui.invoke_menu_action("library.consolidate".into()),
        "backup.now" => {
            let r = app.state.borrow().lib.backup_now("manual");
            match r {
                Ok(p) => app.status(format!("Backup saved: {}", p.display())),
                Err(e) => app.status(format!("{e}")),
            }
            refresh(app);
        }
        "backup.show" => {
            let first = app
                .state
                .borrow()
                .lib
                .backups()
                .ok()
                .and_then(|b| b.first().cloned());
            if let Some(p) = first {
                reveal(&p);
            }
        }
        "update.check" => crate::update::check_now(app, true),
        "stems.download" => crate::stems_model::act(app, "download"),
        "stems.redownload" => crate::stems_model::act(app, "redownload"),
        "stems.remove" => crate::stems_model::act(app, "remove"),
        "stems.cancel" => crate::stems_model::act(app, "cancel"),
        "stems.help" => crate::stems_model::act(app, "help"),
        "stems.clear-remote-token" => {
            if let Err(e) = crate::stems_remote::clear_token() {
                tracing::warn!(error = %e, "failed to clear remote stems token");
            }
            refresh_stems(app);
        }
        "stems.test-remote" => {
            let url = app
                .state
                .borrow()
                .settings
                .analysis
                .stems_remote_url
                .trim()
                .to_string();
            let token = crate::stems_remote::load_token();
            let weak = app.prefs.borrow().window.as_ref().map(|w| w.as_weak());
            with_window(app, |w| {
                w.set_stems_remote_state("idle".into());
                w.set_stems_remote_status(od_i18n::tr("Testing connection …").into());
            });
            if let Some(weak) = weak {
                std::thread::spawn(move || {
                    let res = crate::stems_remote::test_connection(&url, &token);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak.upgrade() {
                            match res {
                                Ok(msg) => {
                                    w.set_stems_remote_state("ready".into());
                                    w.set_stems_remote_status(msg.into());
                                }
                                Err(err) => {
                                    w.set_stems_remote_state("error".into());
                                    w.set_stems_remote_status(err.into());
                                }
                            }
                        }
                    });
                });
            }
        }
        "import.settings" => crate::import::pick_and_import_settings(app),
        "keys.reset-all" => {
            {
                let mut st = app.state.borrow_mut();
                st.keymap.reset_all();
                st.save_keymap();
            }
            set_message(
                app,
                od_i18n::tr("All keys are back to their defaults").into(),
            );
        }
        "keys.replace" => {
            let pending = app.prefs.borrow_mut().pending.take();
            if let Some((id, chord)) = pending {
                {
                    let mut st = app.state.borrow_mut();
                    st.keymap.assign(&id, chord.clone());
                    st.save_keymap();
                }
                let title = keymap::action(&id).map(|a| a.title()).unwrap_or_default();
                set_message(
                    app,
                    od_i18n::trf(
                        "{} now on {}",
                        &[&title, &chord.display(Platform::current())],
                    ),
                );
            }
        }
        "keys.cancel" => {
            app.prefs.borrow_mut().pending = None;
            set_message(app, String::new());
        }
        "keys.export" => {
            let file = rfd::FileDialog::new()
                .set_title(od_i18n::tr("Export keymap"))
                .set_file_name("opendjdecks-keymap.toml")
                .add_filter("TOML", &["toml"])
                .save_file();
            if let Some(f) = file {
                let text = app.state.borrow().keymap.export_toml();
                let m = match std::fs::write(&f, text) {
                    Ok(()) => od_i18n::trf("Keymap exported to {}", &[&f.display()]),
                    Err(e) => format!("{e}"),
                };
                set_message(app, m);
            }
        }
        "keys.import" => {
            let file = rfd::FileDialog::new()
                .set_title(od_i18n::tr("Import keymap"))
                .add_filter("TOML", &["toml"])
                .pick_file();
            if let Some(f) = file {
                let m = import_keymap(app, &f);
                set_message(app, m);
            }
        }
        _ => tracing::warn!(what, "unknown preference action"),
    }
}

fn import_keymap(app: &App, f: &PathBuf) -> String {
    let text = match std::fs::read_to_string(f) {
        Ok(t) => t,
        Err(e) => return format!("{e}"),
    };
    let mut st = app.state.borrow_mut();
    let mut km = st.keymap.clone();
    match km.import_toml(&text) {
        Ok(r) => {
            let conflicts = km.all_conflicts();
            if let Some((a, b, c)) = conflicts.first() {
                let t = |id: &str| keymap::action(id).map(|x| x.title()).unwrap_or_default();
                return od_i18n::trf(
                    "Not imported: {} is used by both {} and {}",
                    &[&c.display(km.platform()), &t(a), &t(b)],
                );
            }
            st.keymap = km;
            st.save_keymap();
            let mut m = od_i18n::trf("Imported {} bindings", &[&r.applied]);
            if !r.unknown.is_empty() || !r.invalid.is_empty() {
                m.push_str(&od_i18n::trf(
                    " · skipped {} unknown, {} invalid",
                    &[&r.unknown.len(), &r.invalid.len()],
                ));
            }
            m
        }
        Err(e) => od_i18n::trf("Not a keymap file: {}", &[&e]),
    }
}

fn with_page(app: &App) -> String {
    let mut page = String::from("audio");
    with_window(app, |w| page = w.get_page().to_string());
    page
}

fn wire_window(app: &Rc<App>, w: &PreferencesWindow) {
    w.on_select_page(handler!(app, |a, p: SharedString| select_page(
        &a,
        p.as_str()
    )));
    w.on_beatport_sign_in(handler!(app, |a, user: SharedString, pass: SharedString| {
        // The field keeps no copy of the password once it is used.
        if let Some(w) = a.prefs.borrow().window.as_ref() {
            w.set_beatport_pass("".into());
        }
        crate::beatport::sign_in(&a, user.as_str(), pass.as_str())
    }));
    w.on_beatport_sign_out(handler!(app, |a| crate::beatport::sign_out(&a)));
    w.on_beatport_check(handler!(app, |a| crate::beatport::check(&a)));
    w.on_beatport_set_client_id(handler!(app, |a, t: SharedString| {
        crate::beatport::set_client_id(&a, t.as_str())
    }));
    w.on_spotify_connect(handler!(app, |a, t: SharedString| {
        crate::spotify::connect(&a, t.as_str())
    }));
    w.on_spotify_disconnect(handler!(app, |a| crate::spotify::disconnect(&a)));
    w.on_spotify_set_client_id(handler!(app, |a, t: SharedString| {
        crate::spotify::set_client_id(&a, t.as_str())
    }));
    w.on_tag_save_api_key(handler!(app, |a, t: SharedString| {
        let trimmed = t.trim().to_string();
        if !trimmed.is_empty() {
            let mut creds = crate::tag_cleaner::creds::load();
            creds.custom_api_key = trimmed;
            if let Err(e) = crate::tag_cleaner::creds::save(&creds) {
                tracing::warn!(error = %e, "failed to save custom AI API key");
            }
        }
        refresh_tag_cleaner(&a);
    }));
    w.on_tag_save_discogs_token(handler!(app, |a, t: SharedString| {
        let trimmed = t.trim().to_string();
        if !trimmed.is_empty() {
            let mut creds = crate::tag_cleaner::creds::load();
            creds.discogs_token = trimmed;
            if let Err(e) = crate::tag_cleaner::creds::save(&creds) {
                tracing::warn!(error = %e, "failed to save Discogs token");
            }
        }
        refresh_tag_cleaner(&a);
    }));
    w.on_stems_save_remote_token(handler!(app, |a, t: SharedString| {
        let trimmed = t.trim().to_string();
        if !trimmed.is_empty() {
            if let Err(e) = crate::stems_remote::save_token(&trimmed) {
                tracing::warn!(error = %e, "failed to save remote stems token");
            }
        }
        refresh_stems(&a);
    }));
    w.on_soulseek_check(handler!(app, |a| crate::soulseek::connect(&a, true)));
    w.on_soulseek_set_socket(handler!(app, |a, t: SharedString| {
        crate::soulseek::set_socket(&a, t.as_str())
    }));
    w.on_soulseek_set_dir(handler!(app, |a, t: SharedString| {
        crate::soulseek::set_download_dir(&a, t.as_str())
    }));
    w.on_soulseek_pick_dir(handler!(app, |a| crate::soulseek::pick_download_dir(
        &a
    )));
    w.on_soulseek_set_auto_start(handler!(app, |a, on: bool| {
        crate::soulseek::set_auto_start(&a, on)
    }));
    w.on_search_settings(handler!(app, |a, t: SharedString| {
        if let Some(page) = page_for_search(t.as_str()) {
            select_page(&a, page);
        }
    }));
    w.on_choose(handler!(app, |a, k: SharedString, i: i32| choose(
        &a,
        k.as_str(),
        i
    )));
    w.on_flag(handler!(
        app,
        |a, k: SharedString, v: bool| if k == "midi.monitor" {
            midi_act(&a, if v { "midi.on" } else { "midi.off" })
        } else {
            flag(&a, k.as_str(), v)
        }
    ));
    w.on_act(handler!(
        app,
        |a, k: SharedString| if k.starts_with("midi.")
            || k.starts_with("learn.")
            || k.starts_with("test.")
            || k.starts_with("setup.")
        {
            midi_act(&a, k.as_str())
        } else {
            act(&a, k.as_str())
        }
    ));
    w.on_search_keys(handler!(app, |a, q: SharedString| {
        a.prefs.borrow_mut().search = q.to_string();
        refresh_keys(&a);
    }));
    w.on_record_key(handler!(app, |a, id: SharedString| start_recording(
        &a,
        id.as_str()
    )));
    w.on_reset_key(handler!(app, |a, id: SharedString| {
        {
            let mut st = a.state.borrow_mut();
            st.keymap.reset(&id);
            // A reset may collide with a binding made since.
            let conflicts: Vec<(String, String, Chord)> = st
                .keymap
                .all_conflicts()
                .into_iter()
                .filter(|(x, y, _)| x == id.as_str() || y == id.as_str())
                .collect();
            for (x, y, c) in conflicts {
                let other = if x == id.as_str() { y } else { x };
                let rest: Vec<Chord> = st
                    .keymap
                    .bindings(&other)
                    .into_iter()
                    .filter(|b| *b != c)
                    .collect();
                st.keymap.set(&other, rest);
            }
            st.save_keymap();
        }
        let title = keymap::action(&id).map(|x| x.title()).unwrap_or_default();
        set_message(&a, od_i18n::trf("{} is back to its default", &[&title]));
    }));
    w.on_clear_key(handler!(app, |a, id: SharedString| clear_binding(&a, &id)));
    w.on_text(handler!(app, |a, k: SharedString, v: SharedString| text(
        &a,
        k.as_str(),
        v.as_str()
    )));
    let weak = Rc::downgrade(app);
    w.on_key_event(move |text, control, meta, alt, shift| {
        let Some(app) = weak.upgrade() else {
            return false;
        };
        key_event(&app, text.as_str(), control, meta, alt, shift)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_rows_group_and_filter() {
        let k = keymap::Keymap::new(Platform::Mac);
        let all = key_rows(&k, "");
        assert_eq!(
            all.iter().filter(|r| !r.header).count(),
            keymap::registry().len()
        );
        assert!(all[0].header);
        let hits = key_rows(&k, "undo");
        assert_eq!(
            hits.iter()
                .filter(|r| !r.header)
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["library.undo", "player.grid.undo"]
        );
        // Searching a key finds its actions.
        let z = key_rows(&k, "⌘z");
        assert!(z.iter().any(|r| r.id == "library.undo"));
        assert!(key_rows(&k, "no such action at all").is_empty());
    }

    #[test]
    fn custom_rows_are_marked() {
        let mut k = keymap::Keymap::new(Platform::Linux);
        k.set(
            "deck1.play",
            vec![Chord::parse("Space", Platform::Linux).unwrap()],
        );
        let rows = key_rows(&k, "deck1.play");
        let r = rows.iter().find(|r| r.id == "deck1.play").unwrap();
        assert!(r.custom);
        assert_eq!(r.binding, "Space");
    }

    #[test]
    fn engine_settings_cover_every_deck_and_channel() {
        let mut s = Settings::default();
        let cmds = engine_settings(&s, 4);
        // 5 per deck (with the remembered master tempo), quantize, 3 per
        // channel, crossfader curve, the external mixer.
        assert_eq!(cmds.len(), 5 * 4 + 1 + 4 * 3 + 1 + 1);
        // A deck's remembered switches win over the defaults.
        let mut m = s.clone();
        m.deck.decks[2].master_tempo = true;
        m.deck.decks[2].tempo_range = "sixteen".into();
        let d = engine_settings(&m, 4);
        assert!(d.iter().any(|c| matches!(c, Command::Deck(2, DeckCommand::SetKeylock(true)))));
        assert!(d.iter().any(|c| matches!(c, Command::Deck(2, DeckCommand::SetTempoRange(TempoRange::Sixteen)))));
        assert!(d.iter().any(|c| matches!(c, Command::Deck(1, DeckCommand::SetKeylock(false)))));
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::Deck(0, DeckCommand::SetSyncMode(od_engine::SyncMode::Beat))
        )));
        assert!(cmds.iter().any(|c| matches!(c, Command::SetQuantize(true))));
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::Deck(3, DeckCommand::SetTempoRange(TempoRange::Ten))
        )));
        assert!(cmds.iter().any(|c| matches!(
            c,
            Command::Channel(0, ChannelCommand::SetEqMode(EqMode::Isolator))
        )));
        s.deck.tempo_range = "wide".into();
        s.deck.jog_mode = "bend".into();
        s.deck.auto_cue = false;
        s.deck.sync_mode = "tempo".into();
        s.mixer.eq_mode = "classic".into();
        s.mixer.fader_curve = "sharp".into();
        s.mixer.crossfader_curve = "cut".into();
        s.mixer.auto_gain = false;
        assert_eq!(
            format!("{:?}", deck_defaults(&s, 0)),
            format!(
                "{:?}",
                vec![
                    DeckCommand::SetTempoRange(TempoRange::Wide),
                    DeckCommand::SetJogMode(JogMode::Bend),
                    DeckCommand::SetAutoCue(false),
                    DeckCommand::SetSyncMode(od_engine::SyncMode::Tempo),
                    DeckCommand::SetKeylock(false),
                ]
            )
        );
        let m = mixer_settings(&s, 2);
        assert!(m.iter().any(|c| matches!(
            c,
            Command::Channel(1, ChannelCommand::SetEqMode(EqMode::Classic))
        )));
        assert!(m.iter().any(|c| matches!(
            c,
            Command::Channel(1, ChannelCommand::SetFaderCurve(FaderCurve::Sharp))
        )));
        assert!(
            m.iter()
                .any(|c| matches!(c, Command::Channel(0, ChannelCommand::SetAutoGain(false))))
        );
        assert!(m.iter().any(|c| matches!(
            c,
            Command::Mixer(MixerCommand::SetCrossfaderCurve(CrossfaderCurve::Cut))
        )));
        assert_eq!(default_deck_zoom(&s), 1.0);
        s.view.zoom_span = 16.0;
        assert_eq!(default_deck_zoom(&s), 2.0);
    }

    #[test]
    fn settings_tables_hold_the_defaults() {
        let d = Settings::default();
        assert!(BUFFER_SIZES.contains(&d.audio.buffer));
        assert!(SAMPLE_RATES.contains(&d.audio.sample_rate));
        assert!(SCALES.contains(&d.view.scale));
        assert_eq!((d.analysis.bpm_min, d.analysis.bpm_max), (70, 180));
        assert!(BPM_RANGES.contains(&(d.analysis.bpm_min, d.analysis.bpm_max)));
        // An older stored range stays what analysis uses and stays selected.
        assert_eq!(bpm_choices((70, 180)), (BPM_RANGES.to_vec(), 0));
        let (ranges, selected) = bpm_choices((87, 175));
        assert_eq!(ranges.len(), 6);
        assert!(BPM_RANGES.contains(&(150, 300)), "a range above 200 BPM");
        assert_eq!(ranges[selected as usize], (87, 175));
        assert!(
            TEMPO_RANGES.contains(&d.deck.tempo_range.as_str())
                && JOG_MODES.contains(&d.deck.jog_mode.as_str())
        );
        assert!(
            EQ_MODES.contains(&d.mixer.eq_mode.as_str())
                && FADER_CURVES.contains(&d.mixer.fader_curve.as_str())
        );
        assert!(CROSSFADER_CURVES.contains(&d.mixer.crossfader_curve.as_str()));
        assert!(
            FONT_SIZES.contains(&d.browser.font_size)
                && LINE_SPACINGS.contains(&d.browser.line_spacing.as_str())
        );
        assert!(ZOOM_SPANS.contains(&d.view.zoom_span) && REC_GAINS.contains(&d.recording.gain_db));
    }
}
