//! Pattern Players: one per deck, fed by CREATE's kits and grooves, played
//! from the MX2's Pattern Player zone (FX unit + PATTERN pads).
//!
//! CREATE still authors kits and patterns. SAVE PATTERN / SEND TO PERFORM
//! write the groove into both players' banks. Empty banks take the drum
//! starters so the MX2 is not mute. The sampler sequencer stays for the
//! Perform sampler panel.

use crate::app::App;
use crate::{create, decks, engine};
use od_engine::{
    drums, Command, EngineState, PATTERN_GROOVES, PATTERN_PLAYERS, PATTERN_SAMPLES, PatternCommand,
    SEQ_STEPS,
};
use std::cell::{Cell, RefCell};

/// Drum starters, same steps as CREATE DRUMS.
const STARTERS: [&[(usize, u16)]; 3] = [
    &[(0, 0x1111), (1, 0x1010), (2, 0x4444)],
    &[(0, 0x0441), (1, 0x1010), (2, 0x5555)],
    &[(0, 0x0401), (1, 0x0100), (2, 0x1555), (3, 0x4000)],
];

#[derive(Clone, Copy)]
struct PadParams {
    pitch: i8,
    decay: u8,
    tone: u8,
}

impl Default for PadParams {
    fn default() -> Self {
        Self {
            pitch: 0,
            decay: 50,
            tone: 50,
        }
    }
}

pub(crate) struct Runtime {
    /// FX unit of this deck is in Pattern Player (SHIFT+ON).
    pub fx_mode: [Cell<bool>; PATTERN_PLAYERS],
    kit: [Cell<u8>; PATTERN_PLAYERS],
    pads: RefCell<[[PadParams; PATTERN_SAMPLES]; PATTERN_PLAYERS]>,
    ready: Cell<bool>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            fx_mode: std::array::from_fn(|_| Cell::new(false)),
            kit: std::array::from_fn(|_| Cell::new(0)),
            pads: RefCell::new([[PadParams::default(); PATTERN_SAMPLES]; PATTERN_PLAYERS]),
            ready: Cell::new(false),
        }
    }
}

fn send(app: &App, player: usize, cmd: PatternCommand) {
    engine::send(app, Command::Pattern(player, cmd));
}

fn kit_params(kit: u8, sample: usize) -> drums::Params {
    let kit = drums::KITS
        .get(kit as usize)
        .unwrap_or(&drums::KITS[0]);
    kit.pads[sample.min(PATTERN_SAMPLES - 1)]
}

fn load_sample(app: &App, player: usize, sample: usize) {
    let p = app.pattern.pads.borrow()[player][sample];
    let params = drums::Params {
        pitch: p.pitch,
        decay: p.decay,
        tone: p.tone,
    }
    .clamped();
    let rate = app.engine.borrow().sample_rate();
    let data = create::drum_sample(sample, params, rate);
    send(
        app,
        player,
        PatternCommand::Load { sample, data },
    );
}

fn apply_create_pads(app: &App, player: usize, params: &[drums::Params]) {
    {
        let mut pads = app.pattern.pads.borrow_mut();
        for s in 0..PATTERN_SAMPLES {
            let p = params[s];
            pads[player][s] = PadParams {
                pitch: p.pitch,
                decay: p.decay,
                tone: p.tone,
            };
        }
    }
    for s in 0..PATTERN_SAMPLES {
        load_sample(app, player, s);
        send(app, player, PatternCommand::SelectSample(s as u8));
        send(app, player, PatternCommand::SetDecay(params[s].decay));
    }
}

fn load_kit(app: &App, player: usize, kit: u8) {
    let kit = kit % drums::KITS.len() as u8;
    app.pattern.kit[player].set(kit);
    let params: [drums::Params; PATTERN_SAMPLES] = std::array::from_fn(|s| kit_params(kit, s));
    send(app, player, PatternCommand::SetKit(kit));
    apply_create_pads(app, player, &params);
    for s in 0..PATTERN_SAMPLES {
        send(app, player, PatternCommand::SelectSample(s as u8));
        send(app, player, PatternCommand::SetPitch(0.0));
    }
    send(app, player, PatternCommand::SelectSample(0));
}

fn starter_steps(i: usize) -> [u16; PATTERN_SAMPLES] {
    let mut steps = [0u16; PATTERN_SAMPLES];
    if let Some(st) = STARTERS.get(i) {
        for &(pad, mask) in *st {
            if pad < PATTERN_SAMPLES {
                steps[pad] = mask;
            }
        }
    }
    steps
}

fn fill_starters(app: &App, player: usize, filled: u8) {
    for g in 0..STARTERS.len() {
        if filled & (1 << g) == 0 {
            send(
                app,
                player,
                PatternCommand::StoreGroove {
                    groove: g,
                    steps: starter_steps(g),
                    swing: 0.0,
                    half_time: false,
                },
            );
        }
    }
}

/// Loads kits and starters once the engine is up.
pub(crate) fn ensure_ready(app: &App) {
    if !engine::ensure_engine(app) {
        return;
    }
    if app.pattern.ready.get() {
        return;
    }
    for p in 0..PATTERN_PLAYERS {
        load_kit(app, p, 0);
        send(app, p, PatternCommand::SetVolume(1.0));
    }
    app.pattern.ready.set(true);
    if let Some(st) = engine::snapshot(app) {
        for p in 0..PATTERN_PLAYERS {
            fill_starters(app, p, st.pattern[p].grooves);
        }
    } else {
        for p in 0..PATTERN_PLAYERS {
            fill_starters(app, p, 0);
        }
    }
}

fn kit_steps_from_create(state: &EngineState) -> [u16; PATTERN_SAMPLES] {
    std::array::from_fn(|i| state.sampler[create::drum_slot(i)].pattern)
}

/// Writes CREATE's current kit groove into both players' bank slot `groove`.
pub(crate) fn feed_from_create(app: &App, groove: usize) {
    if groove >= PATTERN_GROOVES {
        return;
    }
    ensure_ready(app);
    let Some(state) = engine::snapshot(app) else {
        return;
    };
    let steps = kit_steps_from_create(&state);
    let swing = state.sequencer.swing;
    let half_time = state.sequencer.half_time;
    let (kit_id, kit_params) = create::drums_kit_and_params(app);
    let kit = drums::KITS
        .iter()
        .position(|k| k.id == kit_id)
        .unwrap_or(0) as u8;
    for p in 0..PATTERN_PLAYERS {
        let keep = engine::snapshot(app)
            .map(|s| s.pattern[p].sample)
            .unwrap_or(0);
        if app.pattern.kit[p].get() != kit {
            app.pattern.kit[p].set(kit);
            send(app, p, PatternCommand::SetKit(kit));
        }
        apply_create_pads(app, p, &kit_params[..]);
        send(app, p, PatternCommand::SelectSample(keep));
        send(
            app,
            p,
            PatternCommand::StoreGroove {
                groove,
                steps,
                swing,
                half_time,
            },
        );
    }
}

/// This deck's FX unit is in Pattern Player, so PATTERN edits steps.
pub(crate) fn live_edit(app: &App, deck: usize) -> bool {
    deck < PATTERN_PLAYERS && app.pattern.fx_mode[deck].get()
}

pub(crate) fn cycle_fx_mode(app: &App, unit: usize) {
    if unit >= PATTERN_PLAYERS {
        return;
    }
    ensure_ready(app);
    let on = !app.pattern.fx_mode[unit].get();
    app.pattern.fx_mode[unit].set(on);
    if on {
        // The FX knobs now drive the player; a running Tempo FX would stay
        // on with no control left on this unit.
        if engine::snapshot(app).is_some_and(|s| s.tempo_fx[unit].on) {
            crate::fx::toggle_on(app, unit);
        }
        app.status(od_i18n::trf(
            "Deck {}: Pattern Player",
            &[&(unit + 1)],
        ));
    } else {
        send(app, unit, PatternCommand::Play(false));
        if app.decks.borrow().pad_mode[unit] == od_controller::PadMode::PatternRecall {
            decks::set_pad_mode(app, unit, od_controller::PadMode::HotCue);
        }
        app.status(od_i18n::trf("Deck {}: Tempo FX", &[&(unit + 1)]));
    }
}

pub(crate) fn pattern_button(app: &App, deck: usize, shift: bool) {
    if deck >= PATTERN_PLAYERS {
        return;
    }
    if !live_edit(app, deck) {
        return;
    }
    ensure_ready(app);
    if shift {
        send(app, deck, PatternCommand::ClearSample);
        return;
    }
    if app.decks.borrow().pad_mode[deck] == od_controller::PadMode::PatternRecall {
        send(app, deck, PatternCommand::TogglePage);
    } else {
        decks::set_pad_mode(app, deck, od_controller::PadMode::PatternRecall);
        send(app, deck, PatternCommand::SetPage(0));
    }
}

pub(crate) fn toggle_step(app: &App, deck: usize, pad: usize) {
    if !live_edit(app, deck) {
        return;
    }
    ensure_ready(app);
    let Some(st) = engine::snapshot(app) else {
        return;
    };
    let page = st.pattern[deck].page as usize;
    let step = page * 8 + pad.min(7);
    if step < SEQ_STEPS {
        send(app, deck, PatternCommand::ToggleStep { step });
    }
}

pub(crate) fn fill_pads(app: &App, deck: usize, state: &EngineState, rows: &mut [crate::PadView]) {
    if !live_edit(app, deck) || deck >= PATTERN_PLAYERS {
        return;
    }
    let p = &state.pattern[deck];
    let page = p.page as usize;
    let mask = p.steps[p.sample as usize];
    let playhead = p.playing && !p.waiting;
    for r in rows.iter_mut() {
        let step = page * 8 + r.index as usize;
        r.caption = format!("{}", step + 1).into();
        r.sub = Default::default();
        r.set = step < SEQ_STEPS && mask & (1 << step) != 0;
        r.lit = playhead && p.step as usize == step;
    }
}

pub(crate) fn play_toggle(app: &App, player: usize) {
    ensure_ready(app);
    let playing = engine::snapshot(app)
        .map(|s| s.pattern[player].playing)
        .unwrap_or(false);
    send(app, player, PatternCommand::Play(!playing));
}

pub(crate) fn set_volume(app: &App, player: usize, v: f32) {
    ensure_ready(app);
    send(app, player, PatternCommand::SetVolume(v.clamp(0.0, 1.0) * 1.5));
}

pub(crate) fn set_groove_knob(app: &App, player: usize, bipolar: f32) {
    ensure_ready(app);
    let u = ((bipolar + 1.0) * 0.5).clamp(0.0, 1.0);
    let g = ((u * PATTERN_GROOVES as f32) as usize).min(PATTERN_GROOVES - 1) as u8;
    send(app, player, PatternCommand::SetGroove(g));
}

pub(crate) fn set_pitch_knob(app: &App, player: usize, v: f32) {
    ensure_ready(app);
    let pitch = (v.clamp(0.0, 1.0) * 24.0 - 12.0).round();
    send(app, player, PatternCommand::SetPitch(pitch));
}

pub(crate) fn set_decay_knob(app: &App, player: usize, v: f32) {
    ensure_ready(app);
    let decay = (v.clamp(0.0, 1.0) * 100.0).round() as u8;
    let sample = engine::snapshot(app)
        .map(|s| s.pattern[player].sample as usize)
        .unwrap_or(0);
    {
        let mut pads = app.pattern.pads.borrow_mut();
        pads[player][sample].decay = decay;
    }
    send(app, player, PatternCommand::SelectSample(sample as u8));
    send(app, player, PatternCommand::SetDecay(decay));
    load_sample(app, player, sample);
}

pub(crate) fn step_sample(app: &App, player: usize, delta: i32) {
    ensure_ready(app);
    let cur = engine::snapshot(app)
        .map(|s| s.pattern[player].sample as i32)
        .unwrap_or(0);
    let next = (cur + delta).rem_euclid(PATTERN_SAMPLES as i32) as u8;
    send(app, player, PatternCommand::SelectSample(next));
}

pub(crate) fn step_kit(app: &App, player: usize, delta: i32) {
    ensure_ready(app);
    let n = drums::KITS.len() as i32;
    let cur = app.pattern.kit[player].get() as i32;
    let next = (cur + delta).rem_euclid(n) as u8;
    load_kit(app, player, next);
}

pub(crate) fn in_pattern_mode(app: &App, unit: usize) -> bool {
    unit < PATTERN_PLAYERS && app.pattern.fx_mode[unit].get()
}
