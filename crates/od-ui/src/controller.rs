//! Controllers (MIDI): mapped actions → engine commands, and LED feedback.

use crate::app::App;
use crate::{browser, decks, engine, fx, recorder, sampler};
use od_controller::io::{ControllerEvent, ControllerManager};use od_controller::{
    ReleaseFxKind, TempoFxAction, ChannelFxAction, ControlAction, ControlFeedback, CrossfaderSide, DeckAction,
    DeckElement, FeedbackTarget, LedState, MixerAction, MixerElement, PadMode, PatternPlayerAction,
    SamplerAction, StemPart,
};
use od_engine::{
    TEMPO_FX_UNITS, TempoFxCommand, ChannelCommand, Command, DeckCommand, JogMode, MemoryCueJump,
    MixerCommand, ExitFxKind, SamplerCommand, Stem, TempoRange, XfAssign,
};
use od_core::KeyNotation;
use slint::ComponentHandle;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Jog fast path: the controller thread sends platter touch and turns
/// straight to the engine's own command queue as each input is decoded,
/// instead of waiting for the UI frame that drains controller events
/// (16 ms, 33 ms in low-CPU mode). The sender lives behind a mutex that
/// only the controller thread and the UI thread lock, never the audio
/// thread; the queue itself is lock-free.
#[derive(Default)]
pub(crate) struct JogFastPath {
    sender: std::sync::Mutex<Option<od_engine::CommandSender>>,
}

impl JogFastPath {
    fn send(&self, deck: u8, cmd: DeckCommand) -> bool {
        let d = (deck as usize).saturating_sub(1).min(decks::DECKS - 1);
        let mut slot = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_mut() {
            Some(sender) => {
                if let Err(e) = sender.send(Command::Deck(d, cmd)) {
                    tracing::warn!(error = ?e, "jog fast path");
                }
                true
            }
            None => false,
        }
    }

    /// Points the fast path at `engine` (a new command queue of it), or
    /// turns it off with `None` so the UI sends jog actions again.
    fn attach(&self, engine: Option<&mut od_engine::Engine>) {
        let sender = engine.and_then(|e| match e.new_sender() {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!(error = ?e, "jog fast path: no command queue");
                None
            }
        });
        *self.sender.lock().unwrap_or_else(|e| e.into_inner()) = sender;
    }
}

impl od_controller::io::JogSink for JogFastPath {
    fn jog_touch(&self, deck: u8, touched: bool) -> bool {
        self.send(deck, DeckCommand::JogTouch(touched))
    }

    fn jog_turn(&self, deck: u8, ticks: i32) -> bool {
        let per_rev = od_controller::device_module::JOG_TICKS_PER_REVOLUTION as f32;
        self.send(deck, DeckCommand::JogTurn(ticks as f32 / per_rev))
    }
}

#[derive(Default)]
pub(crate) struct Controllers {
    manager: Option<ControllerManager>,
    /// Shared with the controller thread once the manager runs.
    jog_fast: Arc<JogFastPath>,
    /// Name of the connected controller.
    pub name: Option<String>,
    /// [34] The MIDI input given to the lights, and its port while it is
    /// connected.
    lighting_port: String,
    lighting_connected: Option<String>,
    /// Channels closed on connecting whose physical fader has not moved yet
    /// (their level is unknown until it does).
    pub fader_unknown: [bool; crate::decks::DECKS],
}

/// Mapping id of the default layout for a lighting controller
/// (`mappings/lighting/lighting-operator.toml`).
pub(crate) const LIGHTING_LAYOUT: &str = "lighting-operator";

/// [34] Gives the MIDI input `port` to the lights (the lighting layout),
/// and the one given before back to its own mapping. "" gives it back.
pub(crate) fn assign_lighting(app: &App, port: &str) {
    let mut c = app.controller.borrow_mut();
    if c.lighting_port == port {
        return;
    }
    let before = std::mem::replace(&mut c.lighting_port, port.to_string());
    if let Some(m) = c.manager.as_ref() {
        if !before.is_empty() {
            m.assign(&before, None);
        }
        if !port.is_empty() {
            m.assign(port, Some(LIGHTING_LAYOUT));
        }
    }
    if c.lighting_connected.as_deref() != Some(port) {
        c.lighting_connected = None;
    }
}

/// [34] The port of the lighting controller while it is connected.
pub(crate) fn lighting_connected(app: &App) -> Option<String> {
    app.controller.borrow().lighting_connected.clone()
}

/// MIDI inputs present now (for choosing the lighting controller).
pub(crate) fn midi_inputs(app: &App) -> Vec<String> {
    if app.state.borrow().config.headless {
        return Vec::new();
    }
    let mut v = od_controller::io::list_ports()
        .map(|p| p.inputs)
        .unwrap_or_default();
    v.retain(|p| !p.starts_with("OpenDJDecks"));
    v.sort();
    v.dedup();
    v
}


/// Directories with controller mapping files, the ones that win first: the
/// folder next to the app (an install keeps its guided mappings beside the
/// library, under `share/opendjdecks/mappings`), then the mappings compiled
/// with it. A released install must see both: its own files and the
/// built-in set.
fn mappings_dirs() -> Vec<PathBuf> {
    if let Some(d) = od_core::env::var_os("MAPPINGS") {
        return vec![PathBuf::from(d)];
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            let mut found = false;
            for sub in [
                "mappings",
                "Resources/mappings",
                "share/opendjdecks/mappings",
            ] {
                let p = anc.join(sub);
                if p.is_dir() && !dirs.contains(&p) {
                    dirs.push(p);
                    found = true;
                }
            }
            if found {
                break;
            }
        }
    }
    let bundled = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../mappings"));
    if bundled.is_dir() && !dirs.contains(&bundled) {
        dirs.push(bundled);
    }
    dirs
}

/// Every mapping file the app can see. A file of the same name in an
/// earlier directory wins, so a guided mapping saved beside the library
/// replaces the built-in one it was made from.
fn load_mappings() -> Vec<(PathBuf, Result<od_controller::Mapping, od_controller::MappingError>)>
{
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for dir in mappings_dirs() {
        for (path, m) in od_controller::Mapping::load_dir(&dir) {
            let name = path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            if seen.insert(name) {
                out.push((path, m));
            }
        }
    }
    out
}

/// Names of the built-in mapping files (Preferences > Controller).
pub(crate) fn mapping_names() -> Vec<String> {
    let mut v: Vec<String> = load_mappings()
        .into_iter()
        .map(|(path, m)| {
            let file = path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            match m {
                Ok(m) => format!("{} — {file}", m.file.device.name),
                Err(e) => format!("{file} — {e}"),
            }
        })
        .collect();
    v.sort();
    v
}

/// The mappings the self-test can check: the own mapping file first, then
/// the built-in ones (those that load).
pub(crate) fn test_mappings(app: &App) -> Vec<Arc<od_controller::Mapping>> {
    let own = app.state.borrow().settings.controller.mapping_file.clone();
    let mut files = load_mappings();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if !own.is_empty() {
        let p = PathBuf::from(&own);
        files.insert(0, (p.clone(), od_controller::Mapping::load(&p)));
    }
    files.into_iter().filter_map(|(_, m)| m.ok().map(Arc::new)).collect()
}

/// Self-test: every LED of `device`'s mapping on, or back to normal.
pub(crate) fn light_all(app: &App, device: &str, on: bool) {
    if let Some(m) = app.controller.borrow().manager.as_ref() {
        m.light_all(Some(device), on);
    }
}

/// MIDI learn, the monitor and the guided setup need the controllers no
/// mapping knows: their ports are open while one of them runs. [82] So
/// does CREATE, for a MIDI keyboard: while it is shown.
pub(crate) fn refresh_unmapped(app: &App) {
    let want = wants_unmapped(
        {
            let p = app.prefs.borrow();
            p.midi.learning || p.midi.monitoring
        },
        app.controller_setup.borrow().active(),
        app.ui.get_mode().as_str(),
    );
    if let Some(m) = app.controller.borrow().manager.as_ref() {
        m.set_open_unmapped(want);
    }
}

/// Whether the MIDI inputs no mapping knows are open: while MIDI learn or
/// the monitor (`learning`) or the guided setup runs, or CREATE is the mode.
pub(crate) fn wants_unmapped(learning: bool, setup: bool, mode: &str) -> bool {
    learning || setup || mode == "create"
}

/// Mapping id of the connected controller.
pub(crate) fn connected_id(app: &App) -> Option<String> {
    app.controller.borrow().name.clone()
}

/// Starts the controller layer (MIDI) once.
pub(crate) fn start(app: &Rc<App>) {
    let mut c = app.controller.borrow_mut();
    if c.manager.is_some() {
        return;
    }
    let own = app.state.borrow().settings.controller.mapping_file.clone();
    let mut files = load_mappings();
    if !own.is_empty() {
        // The user's file first, so it wins for its device.
        let p = PathBuf::from(&own);
        files.insert(0, (p.clone(), od_controller::Mapping::load(&p)));
    }
    let mappings: Vec<Arc<od_controller::Mapping>> = files
        .into_iter()
        .filter_map(|(path, m)| match m {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "mapping failed to load");
                None
            }
        })
        .collect();
    let manager = ControllerManager::start(mappings, Default::default());
    if !c.lighting_port.is_empty() {
        manager.assign(&c.lighting_port, Some(LIGHTING_LAYOUT));
    }
    manager.set_jog_sink(Some(c.jog_fast.clone()));
    c.manager = Some(manager);
    drop(c);
    sync_jog_fast_path(app);
}

/// The controller layer's MIDI monitor (Preferences ▸ Controller: monitor
/// and learn), once the layer runs.
pub(crate) fn monitor(app: &App) -> Option<od_controller::monitor::MidiMonitor> {
    app.controller
        .borrow()
        .manager
        .as_ref()
        .map(|m| m.monitor().clone())
}

/// Frame tick: controller events. [82] The inputs no mapping knows follow
/// the mode (open while CREATE is shown).
pub(crate) fn poll(app: &App) {
    refresh_unmapped(app);
    let events: Vec<ControllerEvent> = app
        .controller
        .borrow()
        .manager
        .as_ref()
        .map(|c| c.events().try_iter().collect())
        .unwrap_or_default();
    for e in events {
        handle_event(app, e);
    }
}

/// One event of the controller layer.
pub(crate) fn handle_event(app: &App, e: ControllerEvent) {
    match e {
        ControllerEvent::Action { action, delivered, .. } => {
            engine::ensure_engine(app);
            // Already sent to the engine by the jog fast path.
            if delivered
                && matches!(
                    action,
                    ControlAction::Deck {
                        action: DeckAction::JogTouch(_)
                            | DeckAction::JogTurn {
                                mode: od_controller::JogMode::Scratch | od_controller::JogMode::Bend,
                                ..
                            },
                        ..
                    }
                )
            {
                return;
            }
            handle_action(app, action);
        }
        // [82] A note from a MIDI input without a mapping: CREATE's.
        ControllerEvent::Note { port, note, .. } => crate::create::midi_note(app, &port, note),
        ControllerEvent::Connected { device, port, .. } if device == LIGHTING_LAYOUT => {
            app.status(od_i18n::trf("Lighting controller connected: {}", &[&port]));
            app.controller.borrow_mut().lighting_connected = Some(port);
            crate::lighting::refresh(app);
        }
        ControllerEvent::Disconnected { device, port } if device == LIGHTING_LAYOUT => {
            app.status(od_i18n::trf("Lighting controller disconnected: {}", &[&port]));
            app.controller.borrow_mut().lighting_connected = None;
            crate::lighting::refresh(app);
        }
        ControllerEvent::Connected {
            device,
            channel_faders,
            decks: deck_count,
            asks_positions,
            ..
        } => {
            app.controller.borrow_mut().name = Some(device.clone());
            // A unit starts on the first deck of each side.
            decks::reset_shown(app);
            // As many decks as the controller has, or as many as were last
            // chosen with it connected.
            decks::set_deck_count(app, decks::controller_deck_count(app, &device, deck_count as usize));
            // [H1] The app cannot know where the physical channel faders are
            // until they report: its channels close instead of playing at the
            // level the software had, and each fader sets its channel when the
            // unit answers the position request or the fader first moves
            // (soft takeover lets the first position through).
            if channel_faders && engine::ensure_engine(app) {
                for c in 0..decks::DECKS {
                    engine::send(app, Command::Channel(c, ChannelCommand::SetFader(0.0)));
                }
                app.controller.borrow_mut().fader_unknown = [true; decks::DECKS];
            }
            if channel_faders && !asks_positions {
                app.status(od_i18n::trf(
                    "Controller connected: {}. Channels stay silent until you move their faders",
                    &[&device],
                ));
            } else {
                app.status(format!("Controller connected: {device}"));
            }
        }
        ControllerEvent::Disconnected { device, .. } => {
            app.status(format!("Controller disconnected: {device}"));
            decks::reset_shown(app);
            let mut c = app.controller.borrow_mut();
            c.name = None;
            c.fader_unknown = [false; decks::DECKS];
        }
        // A MIDI device without a mapping: say once how to make it a DJ
        // controller. Not in CREATE, where keyboards are welcome as they are,
        // and not for the input given to the lights.
        ControllerEvent::Unmapped { port } => {
            let lights = app.controller.borrow().lighting_port == port;
            if !lights && app.ui.get_mode().as_str() != "create" {
                app.status(od_i18n::trf(
                    "{} has no controller mapping: set it up with View › Controller Setup",
                    &[&port],
                ));
            }
        }
        ControllerEvent::Error(e) => tracing::warn!(error = %e, "controller"),
    }
}

pub(crate) fn next_tempo_range(r: TempoRange) -> TempoRange {
    match r {
        TempoRange::Six => TempoRange::Eight,
        TempoRange::Eight => TempoRange::Ten,
        TempoRange::Ten => TempoRange::Sixteen,
        TempoRange::Sixteen => TempoRange::Wide,
        TempoRange::Wide => TempoRange::Six,
    }
}

/// Trim knob (0..1) → dB (−24..+12).
fn trim_db(v: f32) -> f32 {
    crate::mixer::knob_to_trim(v * 2.0 - 1.0)
}

pub(crate) fn handle_action(app: &App, action: ControlAction) {
    match action {
        ControlAction::Deck { deck, action } => deck_action(
            app,
            (deck as usize).saturating_sub(1).min(decks::DECKS - 1),
            action,
        ),
        ControlAction::Mixer { channel, action } => {
            let c = (channel as usize).saturating_sub(1).min(decks::DECKS - 1);
            let cmd = match action {
                MixerAction::Trim(v) => ChannelCommand::SetTrim(trim_db(v)),
                MixerAction::EqHigh(v) | MixerAction::EqMid(v) | MixerAction::EqLow(v) => {
                    let band = match action {
                        MixerAction::EqHigh(_) => 2,
                        MixerAction::EqMid(_) => 1,
                        _ => 0,
                    };
                    crate::mixer::set_eq(app, c, band, v * 2.0 - 1.0);
                    return;
                }
                MixerAction::PartsToggle => {
                    crate::mixer::toggle_parts(app, c);
                    return;
                }
                MixerAction::ChannelFx(v) => ChannelCommand::SetChannelFxAmount(v),
                MixerAction::ChannelFxToggle => {
                    let on = engine::snapshot(app)
                        .map(|s| s.channels[c].channel_fx_enabled)
                        .unwrap_or(true);
                    ChannelCommand::SetChannelFxEnabled(!on)
                }
                MixerAction::EqKill(band) => {
                    crate::mixer::toggle_kill(app, c, band.index());
                    return;
                }
                MixerAction::Fader(v) => {
                    app.controller.borrow_mut().fader_unknown[c] = false;
                    ChannelCommand::SetFader(v)
                }
                MixerAction::CueToggle => {
                    let on = engine::snapshot(app)
                        .map(|s| s.channels[c].cue)
                        .unwrap_or(false);
                    ChannelCommand::SetCue(!on)
                }
                MixerAction::CrossfaderAssign(side) => {
                    ChannelCommand::SetCrossfaderAssign(match side {
                        CrossfaderSide::A => XfAssign::A,
                        CrossfaderSide::B => XfAssign::B,
                        CrossfaderSide::Thru => XfAssign::Thru,
                    })
                }
            };
            engine::send(app, Command::Channel(c, cmd));
        }
        ControlAction::Crossfader(v) => engine::send(
            app,
            Command::Mixer(MixerCommand::SetCrossfader(v * 2.0 - 1.0)),
        ),
        ControlAction::MasterLevel(v) => {
            engine::send(app, Command::Mixer(MixerCommand::SetMasterLevel(v)))
        }
        ControlAction::HeadphoneMix(v) => {
            engine::send(app, Command::Mixer(MixerCommand::SetHeadphoneMix(v)))
        }
        ControlAction::HeadphoneLevel(v) => {
            engine::send(app, Command::Mixer(MixerCommand::SetHeadphoneLevel(v)))
        }
        ControlAction::Browse(b) => browser::navigate::controller(app, &b),
        ControlAction::RecordingToggle => recorder::toggle_from_controller(app),
        ControlAction::MicToggle => crate::mic::toggle(app),
        ControlAction::Lighting(l) => crate::lighting::controller(app, l),
        ControlAction::BoothLevel(v) => {
            engine::send(app, Command::Mixer(MixerCommand::SetBoothLevel(v)))
        }
        ControlAction::EqSwap(band) => crate::mixer::swap(app, band.index()),
        ControlAction::FxPanic => fx::panic(app),
        ControlAction::SplitCue => crate::mixer::toggle_split_cue(app),
        ControlAction::CrossfaderToggle => crate::mixer::toggle_crossfader(app),
        ControlAction::TempoBlendToggle => crate::mixer::toggle_tempo_blend(app),
        ControlAction::CrossfaderCurve(c) => crate::mixer::set_crossfader_curve(app, c.as_deref()),
        ControlAction::MasterCue => {
            let on = engine::snapshot(app).map(|s| s.master_cue).unwrap_or(false);
            engine::send(app, Command::Mixer(MixerCommand::SetMasterCue(!on)));
        }
        ControlAction::TempoFx { unit, action } => {
            let u = (unit as usize).saturating_sub(1).min(TEMPO_FX_UNITS - 1);
            if crate::pattern::in_pattern_mode(app, u) {
                pattern_fx_action(app, u, action);
            } else {
                tempo_fx_action(app, u, action);
            }
        }
        ControlAction::PatternPlayer { unit, action } => pattern_player_action(
            app,
            (unit as usize).saturating_sub(1).min(TEMPO_FX_UNITS - 1),
            action,
        ),
        ControlAction::ChannelFx(a) => match a {
            ChannelFxAction::Select(name) => match channel_fx_by_name(&name) {
                Some(i) => fx::select_channel_fx(app, i),
                None => tracing::warn!(name, "unknown channel FX in mapping"),
            },
            // One button cycles through the effects (two-deck controllers).
            ChannelFxAction::Next | ChannelFxAction::Toggle => fx::step_channel_fx(app, 1),
            ChannelFxAction::Part(p) => fx::toggle_channel_fx_part(app, stem_of(p)),
            ChannelFxAction::FilterToggle => fx::toggle_channel_fx_filter(app),
            ChannelFxAction::Slot(slot) => fx::select_channel_fx_slot(app, slot),
        },
        ControlAction::Sampler(a) => sampler_action(app, a),
        ControlAction::Ignored => {}
    }
}

/// FX section while the unit is in Pattern Player.
fn pattern_fx_action(app: &App, u: usize, action: TempoFxAction) {
    match action {
        TempoFxAction::Toggle => crate::pattern::play_toggle(app, u),
        TempoFxAction::Level(v) => crate::pattern::set_volume(app, u, v),
        TempoFxAction::Param(v) => crate::pattern::set_groove_knob(app, u, v),
        TempoFxAction::BeatDown => crate::pattern::step_sample(app, u, -1),
        TempoFxAction::BeatUp => crate::pattern::step_sample(app, u, 1),
        TempoFxAction::SelectPrev => crate::pattern::step_kit(app, u, -1),
        TempoFxAction::SelectNext => crate::pattern::step_kit(app, u, 1),
        // Duck is out of this phase; Echo Out stays silent in Pattern Player.
        TempoFxAction::Release { .. }
        | TempoFxAction::AutoBeat
        | TempoFxAction::Tap
        | TempoFxAction::Select(_)
        | TempoFxAction::Assign(_)
        | TempoFxAction::AssignToggle(_)
        | TempoFxAction::BuildUp(_) => {}
    }
}

fn pattern_player_action(app: &App, u: usize, action: PatternPlayerAction) {
    match action {
        PatternPlayerAction::CycleMode => crate::pattern::cycle_fx_mode(app, u),
        PatternPlayerAction::Button { shift } => crate::pattern::pattern_button(app, u, shift),
        PatternPlayerAction::Pitch(v) => {
            if crate::pattern::in_pattern_mode(app, u) {
                crate::pattern::set_pitch_knob(app, u, v);
            }
        }
        PatternPlayerAction::Decay(v) => {
            if crate::pattern::in_pattern_mode(app, u) {
                crate::pattern::set_decay_knob(app, u, v);
            }
        }
    }
}

/// Channel FX index (settings order) of a mapping name.
pub(crate) fn channel_fx_by_name(name: &str) -> Option<usize> {
    let key = crate::fx::channel_fx_key(name);
    crate::settings::CHANNEL_FX.iter().position(|n| *n == key)
}

/// A Tempo FX unit's controls (FX section of the controller).
fn tempo_fx_action(app: &App, u: usize, action: TempoFxAction) {
    match action {
        TempoFxAction::Toggle => fx::toggle_on(app, u),
        // The momentary release button: echo out, as on the hardware,
        // unless the mapping picks brake or backspin.
        TempoFxAction::Release { kind, on } => {
            let kind = match kind {
                ReleaseFxKind::EchoOut => ExitFxKind::EchoOut,
                ReleaseFxKind::Brake => ExitFxKind::VinylBrake,
                ReleaseFxKind::Backspin => ExitFxKind::Backspin,
            };
            fx::release(app, u, kind, on);
        }
        TempoFxAction::Level(v) => fx::send(app, u, TempoFxCommand::SetLevel(v)),
        TempoFxAction::Param(v) => fx::send(app, u, TempoFxCommand::SetParam(v)),
        TempoFxAction::BeatDown => fx::step_unit_beats(app, u, -1),
        TempoFxAction::BeatUp => fx::step_unit_beats(app, u, 1),
        TempoFxAction::AutoBeat => fx::auto_beat(app, u),
        TempoFxAction::Tap => fx::tap(app, u),
        TempoFxAction::SelectNext => fx::step_unit_kind(app, u, 1),
        TempoFxAction::SelectPrev => fx::step_unit_kind(app, u, -1),
        TempoFxAction::Select(name) => match fx::kind_from_name(&name) {
            Some(k) => fx::send(app, u, TempoFxCommand::SetKind(k)),
            None => tracing::warn!(name, "unknown Tempo FX in mapping"),
        },
        TempoFxAction::Assign(ch) => fx::send(
            app,
            u,
            TempoFxCommand::SetTarget(fx::target_from_number(ch as i32)),
        ),
        TempoFxAction::AssignToggle(ch) => fx::toggle_channel(app, u, ch),
        TempoFxAction::BuildUp(bars) => fx::build_up(app, u, bars),
    }
}

/// Sampler section: pads of the shown bank, banks, volume, cue.
fn sampler_action(app: &App, a: SamplerAction) {
    let bank = app.sampler.bank.get();
    match a {
        SamplerAction::Pad { slot, pressed, .. } => {
            sampler::trigger(app, sampler::slot_of(bank, slot as usize), pressed)
        }
        SamplerAction::Stop { slot } => engine::send(
            app,
            Command::Sampler(SamplerCommand::Stop {
                slot: sampler::slot_of(bank, slot as usize),
            }),
        ),
        SamplerAction::BankNext => sampler::step_bank_by(app, 1),
        SamplerAction::BankPrev => sampler::step_bank_by(app, -1),
        SamplerAction::Volume(v) => sampler::set_volume(app, v),
        SamplerAction::CueToggle => sampler::toggle_cue(app),
    }
}

fn stem_of(p: StemPart) -> Stem {
    match p {
        StemPart::Vocals => Stem::Vocals,
        StemPart::Drums => Stem::Drums,
        StemPart::Bass => Stem::Bass,
        StemPart::Inst => Stem::Inst,
    }
}

fn deck_action(app: &App, d: usize, action: DeckAction) {
    // DECK 1/3 or 2/4 on a four-deck unit: the 2-deck view follows.
    if matches!(action, DeckAction::DeckSelect) {
        decks::show_on_side(app, d);
        return;
    }
    let Some(s) = engine::snapshot(app).map(|st| st.decks[d]) else {
        if matches!(action, DeckAction::Load) {
            if crate::browser::navigate::in_lists(app) {
                crate::browser::navigate::enter(app);
            } else {
                decks::load_selected(app, d);
            }
        }
        return;
    };
    let cmd = match action {
        DeckAction::PlayPause => {
            // Starting a deck whose channel is still closed from connecting:
            // say why it is silent.
            if !s.playing && app.controller.borrow().fader_unknown[d] {
                app.status(od_i18n::trf(
                    "Channel {} is silent until you move its fader once",
                    &[&(d + 1)],
                ));
            }
            Some(DeckCommand::TogglePlay)
        }
        DeckAction::CuePress => Some(DeckCommand::Cue(true)),
        DeckAction::CueRelease => Some(DeckCommand::Cue(false)),
        DeckAction::JumpToStart => Some(DeckCommand::Seek { seconds: 0.0 }),
        DeckAction::Sync => {
            decks::toggle_sync(app, d);
            None
        }
        DeckAction::PhraseStart => {
            decks::phrase_start(app, d);
            None
        }
        DeckAction::LoopCapture => {
            decks::capture_loop(app, d);
            None
        }
        DeckAction::LoopSize { steps } => {
            decks::scale_loop(app, d, steps);
            None
        }
        DeckAction::LoopToggle => {
            decks::toggle_loop(app, d);
            None
        }
        DeckAction::BpmScale(f) => {
            decks::bpm_scale(app, d, f as f64);
            None
        }
        DeckAction::SyncOff => Some(DeckCommand::SetSync(false)),
        DeckAction::SetMaster => {
            engine::send(app, Command::SetMasterDeck(Some(d)));
            None
        }
        DeckAction::KeyLock => Some(DeckCommand::SetKeylock(!s.keylock)),
        DeckAction::KeyReset => Some(DeckCommand::SetKeyShift(0.0)),
        DeckAction::KeySync => Some(DeckCommand::SetKeySync(!s.key_sync)),
        DeckAction::TapBpm => {
            decks::tap_bpm(app, d);
            None
        }
        DeckAction::EditInPrepare => {
            crate::edit_in_prepare::toggle(app, d);
            None
        }
        DeckAction::MemoryCueSet => {
            decks::memory_cue(app, d, true);
            None
        }
        DeckAction::MemoryCueDelete => {
            decks::memory_cue(app, d, false);
            None
        }
        DeckAction::StemLevel { stem, level } => Some(DeckCommand::SetStemLevel {
            stem: stem_of(stem),
            level,
        }),
        DeckAction::StemMuteToggle { .. } if !s.stems_available => {
            crate::stems_model::part_pressed(app, d);
            None
        }
        DeckAction::StemSolo { stem, on } => {
            crate::stem_mix::set_solo(app, d, stem_of(stem), on);
            None
        }
        DeckAction::StemKeepOnly { stem } => {
            crate::stem_mix::keep_only(app, d, stem_of(stem));
            None
        }
        DeckAction::StemCue { stem } => {
            crate::stem_mix::toggle_audition(app, d, stem_of(stem));
            None
        }
        DeckAction::StemMuteToggle { stem } => {
            let st = stem_of(stem);
            Some(DeckCommand::SetStemLevel {
                stem: st,
                level: if s.stem_levels[st.index()] < 0.5 {
                    1.0
                } else {
                    0.0
                },
            })
        }
        DeckAction::Tempo(v) => Some(DeckCommand::SetTempoFader(v)),
        DeckAction::TempoRange => Some(DeckCommand::SetTempoRange(next_tempo_range(s.tempo_range))),
        DeckAction::TempoReset => Some(DeckCommand::SetTempoFader(0.0)),
        DeckAction::Quantize => {
            let q = engine::snapshot(app).map(|s| s.quantize).unwrap_or(true);
            engine::send(app, Command::SetQuantize(!q));
            None
        }
        DeckAction::JogTouch(t) => Some(DeckCommand::JogTouch(t)),
        // Which surface of the platter turned does not change the deck's jog
        // mode (VINYL / bend is the deck's setting): the engine scratches while
        // a vinyl-mode platter is touched and bends otherwise. Ticks come in
        // the common unit of the controller layer.
        DeckAction::JogTurn { ticks, mode } => {
            let per_rev = od_controller::device_module::JOG_TICKS_PER_REVOLUTION as f32;
            let rev = ticks as f32 / per_rev;
            if matches!(mode, od_controller::JogMode::Search) {
                // SHIFT + platter: eight times as far, playing or not.
                let by = rev as f64 * 8.0 * od_engine::SECONDS_PER_REVOLUTION;
                Some(DeckCommand::Seek {
                    seconds: (s.position + by).max(0.0),
                })
            } else {
                Some(DeckCommand::JogTurn(rev))
            }
        }
        DeckAction::HotCue { slot, pressed } => Some(DeckCommand::HotCue {
            slot: slot as usize,
            pressed,
        }),
        DeckAction::HotCueDelete { slot } => Some(DeckCommand::DeleteHotCue {
            slot: slot as usize,
        }),
        DeckAction::MemoryCuePrev => Some(DeckCommand::MemoryCue(MemoryCueJump::Previous)),
        DeckAction::MemoryCueNext => Some(DeckCommand::MemoryCue(MemoryCueJump::Next)),
        DeckAction::LoopIn => Some(DeckCommand::LoopIn),
        DeckAction::LoopOut => Some(DeckCommand::LoopOut),
        DeckAction::AutoLoop { beats } => Some(DeckCommand::AutoLoop {
            beats: beats as f64,
        }),
        // 4 BEAT/EXIT: one press leaves a running loop (an IN/OUT one too),
        // otherwise it starts the auto loop. A roll the DJ holds stays.
        DeckAction::AutoLoopOrExit { beats } => match (s.loop_state.active, s.loop_state.roll) {
            (true, true) => None,
            (true, false) => Some(DeckCommand::LoopExit),
            (false, _) => Some(DeckCommand::AutoLoop {
                beats: beats as f64,
            }),
        },
        DeckAction::LoopRoll { beats, pressed } => Some(DeckCommand::LoopRoll {
            beats: beats as f64,
            on: pressed,
        }),
        DeckAction::LoopHalve => Some(DeckCommand::LoopHalve),
        DeckAction::LoopDouble => Some(DeckCommand::LoopDouble),
        // LOOP IN・1/2X, LOOP OUT・2X and CUE/LOOP CALL ◀ / ▶: a running loop
        // halves or doubles, otherwise they do their own job.
        DeckAction::LoopInOrHalve => Some(if s.loop_state.active {
            DeckCommand::LoopHalve
        } else {
            DeckCommand::LoopIn
        }),
        DeckAction::LoopOutOrDouble => Some(if s.loop_state.active {
            DeckCommand::LoopDouble
        } else {
            DeckCommand::LoopOut
        }),
        DeckAction::LoopCall { forward } => Some(match (s.loop_state.active, forward) {
            (true, false) => DeckCommand::LoopHalve,
            (true, true) => DeckCommand::LoopDouble,
            (false, false) => DeckCommand::MemoryCue(MemoryCueJump::Previous),
            (false, true) => DeckCommand::MemoryCue(MemoryCueJump::Next),
        }),
        DeckAction::ReloopExit => Some(if s.loop_state.active {
            DeckCommand::LoopExit
        } else {
            DeckCommand::Reloop
        }),
        DeckAction::BeatJump { beats } => Some(DeckCommand::BeatJump {
            beats: beats as f64,
        }),
        // The ‹ › arrows of the Beat Jump pad mode.
        DeckAction::BeatJumpSize { steps } => {
            decks::step_jump_size(app, d, steps);
            None
        }
        // The −N / +N buttons, once per step.
        DeckAction::BeatJumpSteps { steps } => {
            for _ in 0..steps.unsigned_abs() {
                engine::deck_cmd(app, d, DeckCommand::BeatJumpStep { forward: steps > 0 });
            }
            None
        }
        DeckAction::Slip => Some(DeckCommand::SetSlip(!s.slip)),
        DeckAction::Reverse => Some(DeckCommand::SetReverse(!s.reverse)),
        DeckAction::CutIn(on) => {
            crate::mixer::cut_in(app, d, on);
            None
        }
        DeckAction::PhraseJump { forward } => {
            crate::deck_craft::phrase_jump(app, d, forward);
            None
        }
        DeckAction::DropMark => {
            crate::deck_craft::toggle_drop(app, d);
            None
        }
        DeckAction::Censor(on) => Some(DeckCommand::Censor(on)),
        DeckAction::VinylMode => Some(DeckCommand::SetJogMode(if s.jog_mode == JogMode::Vinyl {
            JogMode::Bend
        } else {
            JogMode::Vinyl
        })),
        DeckAction::SetVinylMode(on) => Some(DeckCommand::SetJogMode(if on {
            JogMode::Vinyl
        } else {
            JogMode::Bend
        })),
        DeckAction::NeedleSearch(f) => Some(DeckCommand::NeedleSearch { fraction: f as f64 }),
        DeckAction::Shift(on) => {
            app.decks.borrow_mut().shift[d] = on;
            None
        }
        DeckAction::PadMode(m) => {
            decks::set_pad_mode(app, d, m);
            None
        }
        // Every pad mode: hot cues, Hold FX, keyboard, key shift, slicer, …
        DeckAction::Pad { index, pressed, .. } => {
            decks::pad(app, d, index as usize, pressed);
            None
        }
        DeckAction::PadAlt { index } => {
            decks::pad_alt(app, d, index as usize);
            None
        }
        // In the lists column LOAD goes in (opens a folder, enters a list),
        // as the encoder's press does; in the track list it loads.
        DeckAction::Load if crate::browser::navigate::in_lists(app) => {
            crate::browser::navigate::enter(app);
            None
        }
        DeckAction::Load => {
            decks::load_selected(app, d);
            None
        }
        _ => None,
    };
    if let Some(c) = cmd {
        engine::deck_cmd(app, d, c);
    }
}

/// Points the jog fast path at the current engine, or turns it off while
/// there is none (audio not started, or lost for good). Called whenever
/// the engine is created or dropped.
pub(crate) fn sync_jog_fast_path(app: &App) {
    let fast = app.controller.borrow().jog_fast.clone();
    let mut host = app.engine.borrow_mut();
    fast.attach(host.engine.as_mut());
}

/// Stops the controller thread (the app quits): the controllers are let go
/// and HID units turn their lights off.
pub(crate) fn stop(app: &App) {
    let manager = app.controller.borrow_mut().manager.take();
    drop(manager);
}

/// LED feedback from the engine state (every 40 ms).
pub(crate) fn feedback(app: &App) {
    let Some(state) = engine::snapshot(app) else {
        return;
    };
    let recording = app.recorder.borrow().is_recording();
    if app.controller.borrow().manager.is_none() {
        return;
    }
    let (channel_fx, channel_fx_slots, channel_fx_slot) = {
        let s = app.state.borrow();
        (
            s.settings.perform.channel_fx.clone(),
            s.settings.perform.channel_fx_slots.clone(),
            s.settings.perform.channel_fx_slot,
        )
    };
    let (deck_time, notation) = {
        let st = app.state.borrow();
        (st.settings.view.deck_time.clone(), st.settings.key_notation())
    };
    let modes = app.decks.borrow().pad_mode;
    let pad_rows: Vec<Vec<crate::PadView>> = (0..decks::DECKS)
        .map(|d| decks::pad_rows(app, d, &state))
        .collect();
    let c = app.controller.borrow();
    let Some(ctrl) = c.manager.as_ref() else {
        return;
    };
    for d in 0..decks::DECKS {
        let s = &state.decks[d];
        let deck = d as u8 + 1;
        let led = |el: DeckElement, on: bool| {
            ControlFeedback::led(FeedbackTarget::Deck { deck, element: el }, on)
        };
        let blink_cue = !s.playing && s.track.is_some();
        ctrl.send_feedback(None, led(DeckElement::Play, s.playing));
        ctrl.send_feedback(
            None,
            ControlFeedback::led_state(
                FeedbackTarget::Deck {
                    deck,
                    element: DeckElement::Cue,
                },
                if blink_cue {
                    od_controller::LedState::Blink
                } else {
                    od_controller::LedState::from_bool(s.playing)
                },
            ),
        );
        ctrl.send_feedback(None, led(DeckElement::Sync, s.sync));
        ctrl.send_feedback(None, led(DeckElement::Master, s.is_master));
        ctrl.send_feedback(None, led(DeckElement::KeyLock, s.keylock));
        ctrl.send_feedback(None, led(DeckElement::Slip, s.slip));
        ctrl.send_feedback(None, led(DeckElement::LoopActive, s.loop_state.active));
        ctrl.send_feedback(None, led(DeckElement::Loaded, s.track.is_some()));
        ctrl.send_feedback(None, led(DeckElement::KeySync, s.key_sync));
        ctrl.send_feedback(None, led(DeckElement::Quantize, state.quantize));
        ctrl.send_feedback(None, led(DeckElement::Censor, s.censor));
        ctrl.send_feedback(None, led(DeckElement::Reverse, s.reverse));
        ctrl.send_feedback(None, led(DeckElement::Vinyl, s.jog_mode == JogMode::Vinyl));
        // Jog display numbers; the output rate-limits the position ring and
        // sends the rest only on change.
        let jd = jog_display(s, &deck_time);
        let num = |el: DeckElement, n: i32| {
            ControlFeedback::number(FeedbackTarget::Deck { deck, element: el }, n)
        };
        ctrl.send_feedback(None, num(DeckElement::Bpm, jd.bpm));
        ctrl.send_feedback(None, num(DeckElement::Speed, jd.speed));
        ctrl.send_feedback(None, led(DeckElement::TimeRemaining, jd.remaining));
        ctrl.send_feedback(None, num(DeckElement::TimeMinutes, jd.minutes));
        ctrl.send_feedback(None, num(DeckElement::TimeSeconds, jd.seconds));
        ctrl.send_feedback(None, num(DeckElement::PositionAngle, jd.position_angle));
        ctrl.send_feedback(
            None,
            match jd.cue_angle {
                Some(a) => num(DeckElement::CueAngle, a),
                None => led(DeckElement::CueAngle, false),
            },
        );
        ctrl.send_feedback(None, num(DeckElement::Key, jd.key));
        ctrl.send_feedback(None, num(DeckElement::KeyShift, jd.key_shift));
        for part in [StemPart::Vocals, StemPart::Drums, StemPart::Bass, StemPart::Inst] {
            ctrl.send_feedback(None, led(DeckElement::StemActive(part), stem_led(s, part)));
        }
        for slot in 0..8u8 {
            ctrl.send_feedback(
                None,
                led(
                    DeckElement::Pad {
                        mode: PadMode::HotCue,
                        index: slot,
                    },
                    s.hot_cues[slot as usize].is_some(),
                ),
            );
        }
        // The pad mode buttons, and the pads of the current mode.
        let mode = modes[d];
        for m in PadMode::ALL {
            ctrl.send_feedback(None, led(DeckElement::PadMode(m), m == mode));
        }
        if d < od_engine::PATTERN_PLAYERS {
            let page = engine::snapshot(app)
                .map(|s| s.pattern[d].page)
                .unwrap_or(0);
            ctrl.send_feedback(
                None,
                ControlFeedback::led(
                    FeedbackTarget::PatternPage { deck },
                    mode == PadMode::PatternRecall
                        && crate::pattern::live_edit(app, d)
                        && page > 0,
                ),
            );
        }
        if mode != PadMode::HotCue {
            for p in &pad_rows[d] {
                let target = FeedbackTarget::Deck {
                    deck,
                    element: DeckElement::Pad {
                        mode,
                        index: p.index as u8,
                    },
                };
                ctrl.send_feedback(
                    None,
                    ControlFeedback::led_state(target, pad_led(p.set, p.lit)),
                );
            }
        }
        ctrl.send_feedback(
            None,
            ControlFeedback::level(
                FeedbackTarget::Mixer {
                    channel: deck,
                    element: MixerElement::Vu,
                },
                state.channels[d].meter.peak.min(1.0),
            ),
        );
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::Mixer {
                    channel: deck,
                    element: MixerElement::Cue,
                },
                state.channels[d].cue,
            ),
        );
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::Mixer {
                    channel: deck,
                    element: MixerElement::ChannelFx,
                },
                state.channels[d].channel_fx_enabled,
            ),
        );
    }
    for u in 0..TEMPO_FX_UNITS {
        let unit = u as u8 + 1;
        let pp = crate::pattern::in_pattern_mode(app, u);
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::TempoFxOn { unit },
                if pp {
                    false
                } else {
                    state.tempo_fx[u].on
                },
            ),
        );
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::PatternPlaying { unit },
                pp && state.pattern[u].playing,
            ),
        );
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::TempoFxRelease { unit },
                state.tempo_fx[u].release == Some(ExitFxKind::EchoOut),
            ),
        );
        for c in 1..=decks::DECKS as u8 {
            ctrl.send_feedback(
                None,
                ControlFeedback::led(
                    FeedbackTarget::TempoFxAssigned { unit, channel: c },
                    fx::on_channel(state.tempo_fx[u].target, c),
                ),
            );
            ctrl.send_feedback(
                None,
                ControlFeedback::led(
                    FeedbackTarget::PatternAssigned { unit, channel: c },
                    pp && fx::on_channel(state.tempo_fx[u].target, c),
                ),
            );
        }
    }
    for name in crate::settings::CHANNEL_FX {
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::ChannelFx(name.to_string()),
                crate::fx::channel_fx_key(name) == crate::fx::channel_fx_key(&channel_fx),
            ),
        );
    }
    ctrl.send_feedback(
        None,
        ControlFeedback::led(
            FeedbackTarget::ChannelFxFilter,
            fx::channel_fx_filter_lit(&channel_fx),
        ),
    );
    let active_slot = fx::matching_channel_fx_slot(&channel_fx, &channel_fx_slots, channel_fx_slot);
    for slot in 1..=4 {
        ctrl.send_feedback(
            None,
            ControlFeedback::led(FeedbackTarget::ChannelFxSlot(slot), active_slot == Some(slot)),
        );
    }
    // Every channel's Channel FX goes on the same part (fx::toggle_channel_fx_part).
    let fx_part = state.channels[0].channel_fx_part;
    for part in [StemPart::Vocals, StemPart::Drums, StemPart::Bass, StemPart::Inst] {
        ctrl.send_feedback(
            None,
            ControlFeedback::led(
                FeedbackTarget::ChannelFxPart(part),
                fx::channel_fx_part_led(fx_part, stem_of(part)),
            ),
        );
    }
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::SamplerCue, state.sampler_cue),
    );
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::MasterCue, state.master_cue),
    );
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::Recording, recording),
    );
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::Mic, state.input.on),
    );
    // Units know classic and Camelot names only; Open Key is a number
    // notation too, so it shows as Camelot.
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::KeyCamelot, notation != KeyNotation::Musical),
    );
    // The browser's own keys: maximized (VIEW) and the preview playing.
    let expanded = app.ui.get_prepare_layout() == "browser"
        || (app.ui.get_mode() == "perform"
            && app.ui.global::<crate::PerformLayout>().get_layout() == "browse")
        || (app.state.borrow().config.kiosk && app.ui.get_browser_open());
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::BrowserExpanded, expanded),
    );
    let previewing = app.state.borrow().player.previewing;
    ctrl.send_feedback(
        None,
        ControlFeedback::led(FeedbackTarget::PreviewPlaying, previewing),
    );
}

/// What a jog display shows for one deck, as the value targets take it
/// (`od_controller::DeckElement`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct JogDisplay {
    /// BPM × 10.
    pub bpm: i32,
    /// Tempo change, -100 % = 0 … +100 % = 9999.
    pub speed: i32,
    /// The time is the remaining time (else the elapsed time).
    pub remaining: bool,
    pub minutes: i32,
    pub seconds: i32,
    pub position_angle: i32,
    /// None: no cue point to mark.
    pub cue_angle: Option<i32>,
    /// 1 = C, 2 = Am, 3 = Db … 24 = Abm; 0 = no key.
    pub key: i32,
    pub key_shift: i32,
}

/// Seconds of playback per platter turn (33 1/3 rpm).
const PLATTER_TURN_S: f64 = 1.8;

/// Where a time in the track stands on a turning platter, 0..=359 degrees.
pub(crate) fn platter_angle(secs: f64) -> i32 {
    ((secs / PLATTER_TURN_S * 360.0).rem_euclid(360.0) as i32).min(359)
}

/// The key code of the jog displays: each major key, in chromatic order
/// from C, followed by its relative minor.
pub(crate) fn display_key(k: od_core::MusicalKey) -> i32 {
    match k.mode {
        od_core::Mode::Major => 2 * k.tonic as i32 + 1,
        od_core::Mode::Minor => 2 * ((k.tonic as i32 + 3) % 12) + 2,
    }
}

/// The jog display of deck `s`. The time is the remaining time like on the
/// screen's decks: of the file with `deck_time` "track", else at the
/// current tempo; the elapsed time while the length is unknown.
pub(crate) fn jog_display(s: &od_engine::DeckState, deck_time: &str) -> JogDisplay {
    let loaded = s.track.is_some();
    let remaining = loaded && s.duration > 0.0;
    let time = if remaining {
        let left = (s.duration - s.position).max(0.0);
        let tempo = if deck_time != "track" && s.tempo.is_finite() && s.tempo > 0.05 {
            s.tempo
        } else {
            1.0
        };
        left / tempo
    } else {
        s.position.max(0.0)
    };
    let secs = time as i64;
    JogDisplay {
        bpm: if loaded {
            (s.bpm * 10.0).round().clamp(0.0, 9999.0) as i32
        } else {
            0
        },
        speed: {
            let t = if loaded && s.tempo.is_finite() { s.tempo } else { 1.0 };
            ((t.clamp(0.0, 2.0) * 9999.0 / 2.0).round() as i32).clamp(0, 9999)
        },
        remaining,
        minutes: (secs / 60).min(99) as i32,
        seconds: (secs % 60) as i32,
        position_angle: platter_angle(s.position),
        cue_angle: loaded.then(|| platter_angle(s.cue_point)),
        key: s.track_key.filter(|_| loaded).map(display_key).unwrap_or(0),
        key_shift: s.key_shift.round().clamp(-12.0, 12.0) as i32,
    }
}

/// Stem button LED: lit while the part is heard (as a stem button press
/// toggles it at half level), dark while muted or with no track. A track
/// without stems plays whole, so every part shows lit.
pub(crate) fn stem_led(s: &od_engine::DeckState, part: StemPart) -> bool {
    s.track.is_some() && (!s.stems_available || s.stem_levels[stem_of(part).index()] >= 0.5)
}

/// Pad LED of a non-hot-cue mode: on while engaged, dim when it has
/// something to play.
pub(crate) fn pad_led(set: bool, lit: bool) -> LedState {
    if lit {
        LedState::On
    } else if set {
        LedState::Dim
    } else {
        LedState::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pads;

    /// [82] The inputs without a mapping are open for learn, the monitor and
    /// the guided setup, and while CREATE is shown; else they stay closed.
    #[test]
    fn unmapped_inputs_open_in_create_only() {
        assert!(wants_unmapped(false, false, "create"));
        assert!(wants_unmapped(true, false, "perform") && wants_unmapped(false, true, "prepare"));
        for mode in ["perform", "prepare", "lighting"] {
            assert!(!wants_unmapped(false, false, mode), "{mode}");
        }
    }

    #[test]
    fn pads() {
        assert_eq!(pads::pad_beats(0), 0.25);
        assert_eq!(pads::pad_beats(9), 32.0);
        assert_eq!(pads::pad_jump(0), -1.0);
        assert_eq!(pads::pad_jump(7), 8.0);
        assert_eq!(next_tempo_range(TempoRange::Six), TempoRange::Eight);
        assert_eq!(next_tempo_range(TempoRange::Eight), TempoRange::Ten);
        assert_eq!(next_tempo_range(TempoRange::Wide), TempoRange::Six);
    }

    #[test]
    fn mapping_names_and_leds() {
        // The channel FX names a four-deck mapping sends.
        for n in ["space", "dub_echo", "crush", "pitch", "noise", "filter"] {
            assert!(channel_fx_by_name(n).is_some(), "{n}");
        }
        assert_eq!(channel_fx_by_name("laser"), None);
        assert_eq!(channel_fx_by_name("smart"), channel_fx_by_name("auto"));
        assert!(channel_fx_by_name("smart").is_some());
        // Every Tempo FX name of that mapping resolves to an effect.
        for n in [
            "low_cut_echo",
            "echo",
            "multi_tap_delay",
            "spiral",
            "reverb",
            "trans",
            "enigma_jet",
            "flanger",
            "phaser",
            "stretch",
            "slip_roll",
            "roll",
            "mobius_saw",
            "mobius_triangle",
        ] {
            assert!(fx::kind_from_name(n).is_some(), "{n}");
        }
        assert_eq!(pad_led(true, true), LedState::On);
        assert_eq!(pad_led(true, false), LedState::Dim);
        assert_eq!(pad_led(false, false), LedState::Off);
    }

    #[test]
    fn stem_leds_show_the_parts_heard() {
        let mut s = od_engine::DeckState {
            track: Some(od_core::TrackId(1)),
            stems_available: true,
            stem_levels: [1.0, 0.0, 0.4, 0.5],
            ..Default::default()
        };
        assert!(stem_led(&s, StemPart::Vocals));
        assert!(!stem_led(&s, StemPart::Drums));
        assert!(!stem_led(&s, StemPart::Bass));
        assert!(stem_led(&s, StemPart::Inst));
        // Without stems the whole track plays.
        s.stems_available = false;
        assert!(stem_led(&s, StemPart::Drums));
        // No track: all dark.
        s.track = None;
        assert!(!stem_led(&s, StemPart::Vocals));
    }

    #[test]
    fn jog_display_projects_the_deck() {
        use od_core::{Mode, MusicalKey};
        let mut s = od_engine::DeckState {
            track: Some(od_core::TrackId(1)),
            duration: 300.0,
            position: 112.5,
            tempo: 1.25,
            bpm: 128.04,
            cue_point: 0.45,
            track_key: Some(MusicalKey::new(9, Mode::Minor)),
            key_shift: -2.0,
            ..Default::default()
        };
        // 112.5 s = 62.5 turns: half a turn. 187.5 s left at +25 % = 150 s.
        let jd = jog_display(&s, "tempo");
        assert_eq!(
            jd,
            JogDisplay {
                bpm: 1280,
                speed: 6249,
                remaining: true,
                minutes: 2,
                seconds: 30,
                position_angle: 180,
                cue_angle: Some(90),
                key: 2,
                key_shift: -2,
            }
        );
        // The file's time left: 187.5 s.
        let jd = jog_display(&s, "track");
        assert_eq!((jd.minutes, jd.seconds), (3, 7));
        // Length unknown: elapsed time.
        s.duration = 0.0;
        let jd = jog_display(&s, "track");
        assert!(!jd.remaining);
        assert_eq!((jd.minutes, jd.seconds), (1, 52));
        // Keys: C = 1, B = 23, Abm = 24; the wheel never shows 360.
        assert_eq!(display_key(MusicalKey::new(0, Mode::Major)), 1);
        assert_eq!(display_key(MusicalKey::new(11, Mode::Major)), 23);
        assert_eq!(display_key(MusicalKey::new(8, Mode::Minor)), 24);
        assert_eq!(platter_angle(1.8 - 1e-9), 359);
        assert_eq!(platter_angle(-0.45), 270);
        // No track: nothing to show.
        s.track = None;
        let jd = jog_display(&s, "tempo");
        assert_eq!((jd.bpm, jd.speed, jd.cue_angle, jd.key), (0, 5000, None, 0));
    }

    #[test]
    fn controller_trim_spans_the_knob() {
        assert_eq!(trim_db(0.0), -24.0);
        assert_eq!(trim_db(0.5), 0.0);
        assert_eq!(trim_db(1.0), 12.0);
    }
}
