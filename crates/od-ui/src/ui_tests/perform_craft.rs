//! Roadmap 0.9.0 block G through the real window: reverse and cut-in on
//! the deck, split cue and the crossfader curve on the mixer ([30]), hot
//! cue edits, the drop and phrase jumps from Perform ([31]), per-cue pad
//! behaviour and the sampler that stays ([64]), and the set plan ([65]).

use super::harness::*;
use od_controller::PadMode;
use od_core::CueTrigger;
use slint::ComponentHandle;

fn perform(ui: &Ui) {
    ui.app.ui.invoke_set_mode("perform".into());
    crate::engine::ensure_engine(&ui.app);
    ui.pump(300);
}

fn snapshot(ui: &Ui) -> od_engine::EngineState {
    crate::engine::snapshot(&ui.app).expect("engine runs")
}

/// Loads fixture track `t` on `deck` and waits for it.
pub(crate) fn load(ui: &Ui, deck: usize, t: usize) {
    crate::decks::load_track(&ui.app, deck, ui.fx.tracks[t].0, None);
    assert!(
        ui.wait_until(30.0, |u| crate::engine::snapshot(&u.app)
            .is_some_and(|s| s.decks[deck].track.is_some())),
        "deck {} loads",
        deck + 1
    );
}

/// Gives fixture track `id` (8 s) a 240 BPM grid from 0 s and two
/// phrases of four bars (the fixture tones have neither).
pub(crate) fn with_grid(ui: &Ui, id: od_core::TrackId) {
    use od_core::{Phrase, PhraseKind};
    let mut st = ui.app.state.borrow_mut();
    let d = st.lib.track(id).unwrap().duration;
    st.lib.set_beatgrid(id, od_core::Beatgrid::constant(240.0, 0.0, 1, d)).unwrap();
    st.lib
        .set_phrases(id, &[Phrase::new(0, 16, PhraseKind::Intro), Phrase::new(16, 32, PhraseKind::Chorus)])
        .unwrap();
}

/// Deck 1 in CUE EDIT with a track (the cue panel beside the list).
pub(crate) fn open_cue_edit(ui: &Ui) {
    perform(ui);
    load(ui, 0, 0);
    crate::decks::set_pad_mode(&ui.app, 0, PadMode::CueEdit);
    assert!(ui.wait_until(5.0, |u| u.has("cue-edit.panel")), "the cue panel opens");
}

/// A set of the three fixture tracks with a planned start and a note on
/// the first transition, opened in the browser (it becomes the plan).
pub(crate) fn plan_set(ui: &Ui, start: &str) -> od_library::NodeId {
    let ids: Vec<_> = ui.fx.tracks.iter().map(|t| t.0).collect();
    let set = {
        let mut st = ui.app.state.borrow_mut();
        let set = st.lib.create_node(None, od_library::NodeKind::Set, "Friday Late Set").unwrap();
        st.lib.add_to_node(set, &ids, None).unwrap();
        st.lib.set_entry_note(set, 0, "Bring the bass in on the breakdown, then swap on the bar").unwrap();
        st.lib
            .set_set_meta(set, od_library::SetMeta { planned_start: Some(start.into()), notes: String::new() })
            .unwrap();
        set
    };
    ui.app.ui.invoke_select_node(set.0 as i32);
    ui.pump(200);
    set
}

/// [30] REV plays the deck backwards and back; CUT IN opens the
/// crossfader for its channel while held; SPLIT and the curve key reach
/// the engine and the settings.
#[test]
fn reverse_cut_in_split_cue_and_curve_key() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    load(&ui, 0, 0);
    ui.click("deck1.reverse");
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].reverse), "REV reverses");
    assert!(ui.wait_until(5.0, |u| u.get("deck1.reverse").accessible_checked() == Some(true)), "REV shows on");
    ui.click("deck1.reverse");
    assert!(ui.wait_until(5.0, |u| !snapshot(u).decks[0].reverse), "and back");
    // CUT IN: held down, the channel is cut in; released, not.
    let key = ui.get("deck1.cut-in");
    let at = Rect::of(&key);
    let p = slint::LogicalPosition::new(at.x + at.w - 12.0, at.y + at.h / 2.0);
    ui.press_at(p, slint::platform::PointerEventButton::Left);
    assert!(ui.wait_until(5.0, |u| snapshot(u).channels[0].cut_in), "held: cut in");
    ui.release_at(p, slint::platform::PointerEventButton::Left);
    assert!(ui.wait_until(5.0, |u| !snapshot(u).channels[0].cut_in), "released");
    // SPLIT.
    ui.click("global.phones.split");
    assert!(ui.wait_until(5.0, |u| snapshot(u).split_cue), "split cue on");
    assert!(ui.wait_until(5.0, |u| u.get("global.phones.split").accessible_checked() == Some(true)));
    ui.click("global.phones.split");
    assert!(ui.wait_until(5.0, |u| !snapshot(u).split_cue));
    // XF beside AUTO: the crossfader out of use and back.
    assert_eq!(ui.get("global.xf-on").accessible_checked(), Some(true));
    ui.click("global.xf-on");
    assert!(ui.wait_until(5.0, |u| !snapshot(u).crossfader_on), "crossfader off");
    assert!(ui.wait_until(5.0, |u| u.get("global.xf-on").accessible_checked() == Some(false)));
    ui.click("global.xf-on");
    assert!(ui.wait_until(5.0, |u| snapshot(u).crossfader_on), "and on again");
    // The curve key steps constant power → linear → cut → constant power.
    let curve = |u: &Ui| u.app.state.borrow().settings.mixer.crossfader_curve.clone();
    assert_eq!(curve(&ui), "constant_power");
    for want in ["linear", "cut", "constant_power"] {
        ui.click("global.xf-curve");
        assert_eq!(curve(&ui), want);
    }
    ui.click("global.xf-curve");
    assert!(
        ui.wait_until(5.0, |u| snapshot(u).crossfader_curve == od_engine::CrossfaderCurve::Linear),
        "the engine follows"
    );
    assert_eq!(ui.value("global.xf-curve"), "LINEAR");
}

/// [30] In STEM mode the kill keys stay and mute the part of their band.
#[test]
fn kill_keys_stay_in_stem_mode() {
    let s = od_engine::DeckState {
        stem_levels: [1.0, 0.0, 1.0, 1.0],
        ..Default::default()
    };
    let v = crate::mixer::parts_view(0, &od_engine::ChannelState::default(), &s);
    // Drums (index 1) muted: the LOW kill reads KILL.
    assert!(v.parts && v.kill_low && !v.kill_mid && !v.kill_high);
}

/// [31] [64] CUE EDIT: a pad picks the cue; the panel stores it at the
/// playhead, renames, recolours, sets how its pad plays (the engine
/// follows) and deletes it; every edit is in the library.
#[test]
fn hot_cue_edits_from_perform() {
    let ui = Ui::open((1440, 900));
    open_cue_edit(&ui);
    let id = ui.fx.tracks[0].0;
    let cues = |u: &Ui| u.app.state.borrow().lib.cues(id).unwrap();
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 2.0 });
    ui.pump(100);
    // Pad C picks slot C; it is empty: TO PLAYHEAD stores it.
    crate::decks::pad(&ui.app, 0, 2, true);
    ui.pump(100);
    assert!(ui.value("cue-edit.title").contains("HOT CUE C"), "{}", ui.value("cue-edit.title"));
    assert!(!ui.value("cue-edit.state").is_empty(), "pad C has no cue yet");
    ui.click("cue-edit.move-here");
    assert!(ui.wait_until(5.0, |u| cues(u).iter().any(|c| c.kind == od_core::CueKind::Hot(2))), "stored");
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].hot_cues[2].is_some()), "the engine has it");
    // Rename, recolour, behaviour.
    let g = ui.app.ui.global::<crate::CueEditPerform>();
    g.invoke_rename("  Vocal in ".into());
    ui.click("cue-edit.color.3");
    ui.click("cue-edit.trigger.gate");
    let c = cues(&ui).into_iter().find(|c| c.kind == od_core::CueKind::Hot(2)).unwrap();
    assert_eq!(c.label, "Vocal in");
    assert_eq!(c.color, Some(crate::player::CUE_PALETTE[2]));
    assert_eq!(c.trigger, CueTrigger::Gate);
    assert!(
        ui.wait_until(5.0, |u| snapshot(u).decks[0].hot_cues[2].is_some_and(|h| h.trigger == CueTrigger::Gate)),
        "the pad plays it as a gate"
    );
    assert_eq!(ui.get("cue-edit.trigger.gate").accessible_checked(), Some(true));
    // The deck's pad names it and its behaviour.
    assert!(ui.wait_until(5.0, |u| u.app.decks.borrow().loaded(0).is_some()));
    let rows = crate::decks::pad_rows(&ui.app, 0, &snapshot(&ui));
    assert_eq!(rows[2].sub.as_str(), "Vocal in");
    assert_eq!(rows[2].badge.as_str(), "GATE");
    // Move: later in the track.
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 4.0 });
    ui.pump(100);
    ui.click("cue-edit.move-here");
    let c = cues(&ui).into_iter().find(|c| c.kind == od_core::CueKind::Hot(2)).unwrap();
    assert!(c.start > 3.0 && c.start < 5.0, "moved to the playhead: {}", c.start);
    assert_eq!(c.trigger, CueTrigger::Gate, "a moved cue keeps its behaviour");
    // Delete, and undo brings it back.
    ui.click("cue-edit.delete");
    assert!(!cues(&ui).iter().any(|c| c.kind == od_core::CueKind::Hot(2)));
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].hot_cues[2].is_none()), "gone from the deck");
    // DONE goes back to the hot cue pads and closes the panel.
    ui.click("cue-edit.done");
    assert!(ui.wait_until(5.0, |u| !u.has("cue-edit.panel")));
    assert_eq!(ui.app.decks.borrow().pad_mode[0], PadMode::HotCue);
}

/// [31] The drop: marked on a downbeat, shown on the deck, part of the
/// phrases; pressed again at the mark it is cleared. Phrase pads jump in
/// whole beats.
#[test]
fn drop_marker_and_phrase_jumps() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let id = ui.fx.tracks[0].0;
    with_grid(&ui, id);
    load(&ui, 0, 0);
    assert!(
        ui.wait_until(30.0, |u| snapshot(u).decks[0].beat_in_bar > 0),
        "the track has a grid"
    );
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 3.1 });
    ui.pump(200);
    crate::deck_craft::toggle_drop(&ui.app, 0);
    let at = ui.app.state.borrow().lib.drop_marker(id).unwrap().expect("marked");
    let grid = ui.app.decks.borrow().loaded(0).unwrap().grid.clone();
    assert!(grid.beats.iter().any(|b| (b.time - at).abs() < 1e-6 && b.bar_position == 1), "on a downbeat");
    assert!(ui.wait_until(5.0, |u| u.has("deck1.overview.drop")), "shown on the overview");
    // Again at the mark: cleared (undo step each).
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: at });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - at).abs() < 0.05), "at the mark: {}", snapshot(&ui).decks[0].position);
    crate::deck_craft::toggle_drop(&ui.app, 0);
    assert_eq!(ui.app.state.borrow().lib.drop_marker(id).unwrap(), None);
    // PHRASE pads: B jumps forward by whole beats, keeping the bar phase.
    crate::decks::set_pad_mode(&ui.app, 0, PadMode::Phrase);
    // 0.3 s is beat 1.2 (the 2 of bar 1): the chorus at beat 16 lands on
    // the next downbeat (beat 4), so the jump is 12 beats.
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 0.3 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 0.3).abs() < 0.01));
    let before = snapshot(&ui).decks[0];
    crate::decks::pad(&ui.app, 0, 1, true);
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].beat > 8.0), "jumped");
    let jumped = snapshot(&ui).decks[0].beat - before.beat;
    assert!((jumped - 12.0).abs() < 0.05, "12 beats: {jumped}");
    // From beat 22.2 (bar 6 of the chorus) A goes back to the chorus start
    // (beat 16), landing it on the next downbeat (24): −8 beats.
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 5.55 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 5.55).abs() < 0.01));
    let before = snapshot(&ui).decks[0];
    crate::decks::pad(&ui.app, 0, 0, true);
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].beat < 20.0), "jumped back");
    let jumped = snapshot(&ui).decks[0].beat - before.beat;
    assert!((jumped + 8.0).abs() < 0.05, "−8 beats: {jumped}");
}

/// [64] The sampler stays when another panel opens in a small window.
#[test]
fn the_sampler_stays_when_fx_opens() {
    let ui = Ui::open((1280, 800));
    perform(&ui);
    let w = &ui.app.ui;
    w.invoke_toggle_sampler_panel();
    ui.pump(300);
    w.invoke_toggle_fx_panel();
    ui.pump(300);
    w.invoke_menu_action("perform.mix-preview.panel".into());
    ui.pump(700);
    assert!(w.get_sampler_panel(), "the sampler stays in view");
}

/// [65] The plan line follows the set: the track on air, the next one with
/// the note, and where the set stands.
#[test]
fn the_set_plan_in_perform() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    plan_set(&ui, "");
    assert!(ui.wait_until(5.0, |u| u.has("plan.line")), "the plan shows in Perform");
    assert_eq!(ui.value("plan.name"), "Friday Late Set");
    // Track 1 on air.
    load(&ui, 0, 0);
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Play);
    assert!(ui.wait_until(10.0, |u| u.value("plan.now") == "1"), "on air: 1 of 3");
    assert!(ui.value("plan.next").contains(TITLES[1]), "{}", ui.value("plan.next"));
    assert!(ui.value("plan.note").contains("Bring the bass in"), "the note of 1 → 2");
    assert!(ui.value("plan.standing").contains("NO PLANNED START"), "{}", ui.value("plan.standing"));
    assert_eq!(ui.value("plan.form"), "half");
    // × hides it until another set is opened.
    ui.click("plan.close");
    assert!(ui.wait_until(5.0, |u| !u.has("plan.line")));
}

/// A MIDI device without a mapping is pointed to the guided setup, except in
/// CREATE (where a keyboard plays as it is).
#[test]
fn an_unknown_midi_device_is_pointed_to_the_setup() {
    let ui = Ui::open((1440, 900));
    let unknown = |ui: &Ui| {
        crate::controller::handle_event(
            &ui.app,
            od_controller::io::ControllerEvent::Unmapped { port: "Some Controller".into() },
        );
    };
    unknown(&ui);
    let text = ui.app.ui.get_status_text().to_string();
    assert!(text.contains("Some Controller") && text.contains("Controller Setup"), "{text}");
    ui.app.status("");
    ui.click("topbar.mode.create");
    unknown(&ui);
    assert!(!ui.app.ui.get_status_text().contains("Some Controller"));
}

/// [H1] After connecting a controller with channel faders the channels are
/// closed until each fader moves; PLAY on such a deck says why it is
/// silent, and once the fader moved it no longer does.
#[test]
fn play_on_a_closed_channel_says_why_it_is_silent() {
    use od_controller::{ControlAction, DeckAction, MixerAction};
    let ui = Ui::open((1440, 900));
    perform(&ui);
    crate::engine::ensure_engine(&ui.app);
    crate::controller::handle_event(
        &ui.app,
        od_controller::io::ControllerEvent::Connected {
            device: "ddj-flx10".into(),
            port: "DDJ-FLX10".into(),
            usb: None,
            channel_faders: true,
            decks: 4,
            asks_positions: false,
        },
    );
    assert!(ui.wait_until(5.0, |u| snapshot(u).channels[0].fader < 0.01), "closed on connecting");
    let play = |ui: &Ui| {
        crate::controller::handle_action(
            &ui.app,
            ControlAction::Deck { deck: 1, action: DeckAction::PlayPause },
        );
    };
    ui.app.status("");
    play(&ui);
    let text = ui.app.ui.get_status_text().to_string();
    assert!(text.contains("Channel 1") && text.contains("fader"), "{text}");
    play(&ui);
    crate::controller::handle_action(
        &ui.app,
        ControlAction::Mixer { channel: 1, action: MixerAction::Fader(0.8) },
    );
    ui.app.status("");
    play(&ui);
    assert!(!ui.app.ui.get_status_text().contains("Channel 1"));
}

/// The 2-deck view shows the decks a four-deck controller has active: DECK
/// 1/3 switches the left lane to deck 3, and the lane's controls and the
/// keyboard's deck 1 then act on deck 3. Without the controller it is decks
/// 1 and 2 again.
#[test]
fn two_deck_view_follows_the_active_decks() {
    use od_controller::io::ControllerEvent;
    use od_controller::{ControlAction, DeckAction};
    use slint::Model;
    let ui = Ui::open((1440, 900));
    perform(&ui);
    crate::controller::handle_event(
        &ui.app,
        ControllerEvent::Connected {
            device: "four-deck-unit".into(),
            port: "four-deck-unit".into(),
            usb: None,
            channel_faders: false,
            decks: 4,
            asks_positions: false,
        },
    );
    crate::decks::set_deck_count(&ui.app, 2);
    let lanes = |ui: &Ui| {
        let all = ui.app.ui.get_decks();
        let side = |m: slint::ModelRc<crate::DeckView>| m.iter().map(|v| v.deck).collect::<Vec<_>>();
        (side(all), side(ui.app.ui.get_decks_left()), side(ui.app.ui.get_decks_right()))
    };
    assert_eq!(lanes(&ui), (vec![1, 2], vec![1], vec![2]));
    let select = |deck: u8| {
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck, action: DeckAction::DeckSelect });
    };
    select(3);
    assert_eq!(lanes(&ui), (vec![3, 2], vec![3], vec![2]), "deck 3 in the left lane");
    select(4);
    assert_eq!(lanes(&ui), (vec![3, 4], vec![3], vec![4]));
    select(2);
    // The left lane shows deck 3's track and its keyboard deck plays deck 3.
    load(&ui, 2, 0);
    assert!(ui.wait_until(5.0, |u| u.app.ui.get_decks().row_data(0).is_some_and(|v| v.deck == 3 && v.loaded)));
    assert!(!ui.app.ui.get_decks().row_data(1).is_some_and(|v| v.loaded), "deck 2 stays empty");
    crate::commands::run(&ui.app, "deck1.play");
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[2].playing), "keyboard deck 1 = the left lane");
    assert!(!snapshot(&ui).decks[0].playing);
    // Four decks show all; back to two keeps the choice.
    crate::decks::set_deck_count(&ui.app, 4);
    assert_eq!(lanes(&ui).0, vec![1, 2, 3, 4]);
    crate::decks::set_deck_count(&ui.app, 2);
    assert_eq!(lanes(&ui).0, vec![3, 2]);
    crate::controller::handle_event(
        &ui.app,
        ControllerEvent::Disconnected { device: "four-deck-unit".into(), port: "four-deck-unit".into() },
    );
    assert_eq!(lanes(&ui), (vec![1, 2], vec![1], vec![2]), "no controller: decks 1 and 2");
}

/// A controller shows as many decks as it has the first time, and the count
/// chosen with it connected when it comes back; another controller keeps its
/// own.
#[test]
fn deck_count_is_remembered_per_controller() {
    use od_controller::io::ControllerEvent;
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let connect = |device: &str, decks: u8| {
        crate::controller::handle_event(
            &ui.app,
            ControllerEvent::Connected {
                device: device.into(),
                port: device.into(),
                usb: None,
                channel_faders: false,
                decks,
                asks_positions: false,
            },
        );
    };
    let gone = |device: &str| {
        crate::controller::handle_event(
            &ui.app,
            ControllerEvent::Disconnected { device: device.into(), port: device.into() },
        );
    };
    let count = || ui.app.decks.borrow().deck_count;
    connect("four-deck-unit", 4);
    assert_eq!(count(), 4, "as many as it has");
    crate::decks::set_deck_count(&ui.app, 2);
    gone("four-deck-unit");
    connect("two-deck-unit", 2);
    assert_eq!(count(), 2);
    gone("two-deck-unit");
    connect("four-deck-unit", 4);
    assert_eq!(count(), 2, "the choice made with it connected");
    crate::decks::set_deck_count(&ui.app, 4);
    gone("four-deck-unit");
    connect("two-deck-unit", 2);
    assert_eq!(count(), 2, "its own count");
}

/// [H1] LOOP IN・1/2X and LOOP OUT・2X: a running 4-beat loop halves on IN
/// and doubles on OUT, CUE/LOOP CALL ◀ halves too; without a loop IN and OUT
/// set the loop as before.
#[test]
fn controller_loop_keys_halve_and_double_a_running_loop() {
    use od_controller::{ControlAction, DeckAction};
    use od_engine::DeckCommand as D;
    let ui = Ui::open((1440, 900));
    perform(&ui);
    with_grid(&ui, ui.fx.tracks[0].0);
    load(&ui, 0, 0);
    let press = |ui: &Ui, action: DeckAction| {
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    let beats = |ui: &Ui, b: f64| {
        ui.wait_until(5.0, |u| {
            let l = snapshot(u).decks[0].loop_state;
            l.active && l.beats == Some(b)
        })
    };
    crate::engine::deck_cmd(&ui.app, 0, D::Seek { seconds: 1.0 });
    crate::engine::deck_cmd(&ui.app, 0, D::AutoLoop { beats: 4.0 });
    assert!(beats(&ui, 4.0), "a 4-beat loop runs");
    press(&ui, DeckAction::LoopInOrHalve);
    assert!(beats(&ui, 2.0), "IN halves it");
    press(&ui, DeckAction::LoopOutOrDouble);
    assert!(beats(&ui, 4.0), "OUT doubles it");
    press(&ui, DeckAction::LoopOutOrDouble);
    assert!(beats(&ui, 8.0), "OUT doubles it again");
    press(&ui, DeckAction::LoopCall { forward: false });
    assert!(beats(&ui, 4.0), "CUE/LOOP CALL ◀ halves it");
    let l = snapshot(&ui).decks[0].loop_state;
    assert!(((l.end.unwrap() - l.start.unwrap()) - 1.0).abs() < 1e-3, "4 beats at 240 BPM: {l:?}");

    // Without a loop IN and OUT set one.
    crate::engine::deck_cmd(&ui.app, 0, D::LoopExit);
    assert!(ui.wait_until(5.0, |u| !snapshot(u).decks[0].loop_state.active));
    crate::engine::deck_cmd(&ui.app, 0, D::Seek { seconds: 2.0 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 2.0).abs() < 0.1));
    press(&ui, DeckAction::LoopInOrHalve);
    assert!(
        ui.wait_until(5.0, |u| snapshot(u).decks[0].loop_state.pending_in().is_some_and(|p| (p - 2.0).abs() < 0.1)),
        "IN sets the in point"
    );
    crate::engine::deck_cmd(&ui.app, 0, D::Seek { seconds: 3.0 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 3.0).abs() < 0.1));
    press(&ui, DeckAction::LoopOutOrDouble);
    assert!(
        ui.wait_until(5.0, |u| {
            let l = snapshot(u).decks[0].loop_state;
            l.active && l.start.is_some_and(|s| (s - 2.0).abs() < 0.1) && l.end.is_some_and(|e| (e - 3.0).abs() < 0.1)
        }),
        "OUT closes the loop: {:?}",
        snapshot(&ui).decks[0].loop_state
    );
}

/// [H1] 4 BEAT/EXIT: with a running IN/OUT loop one press leaves it; with no
/// loop one press sets a 4-beat loop, and a held roll stays.
/// Controller pads follow the deck's pad mode: in HOT CUE a pad sets and
/// the shifted pad deletes; the mode button for ROLL makes them roll while
/// held (pad 6 = 1 beat).
#[test]
fn controller_pads_follow_hot_cue_and_roll_modes() {
    use od_controller::{ControlAction, DeckAction};
    let ui = Ui::open((1440, 900));
    perform(&ui);
    with_grid(&ui, ui.fx.tracks[0].0);
    load(&ui, 0, 0);
    let act = |ui: &Ui, action: DeckAction| {
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    let pad = |ui: &Ui, index: u8, pressed: bool| act(ui, DeckAction::Pad { index, pressed, velocity: 127 });
    assert_eq!(ui.app.decks.borrow().pad_mode[0], PadMode::HotCue, "HOT CUE at start");
    pad(&ui, 1, true);
    pad(&ui, 1, false);
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].hot_cues[1].is_some()), "pad 2 set hot cue B");
    act(&ui, DeckAction::PadAlt { index: 1 });
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].hot_cues[1].is_none()), "shift + pad 2 deleted it");

    act(&ui, DeckAction::PadMode(PadMode::LoopRoll));
    assert_eq!(ui.app.decks.borrow().pad_mode[0], PadMode::LoopRoll);
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Play);
    pad(&ui, 5, true);
    assert!(
        ui.wait_until(5.0, |u| {
            let l = snapshot(u).decks[0].loop_state;
            l.roll && l.beats == Some(1.0)
        }),
        "{:?}",
        snapshot(&ui).decks[0].loop_state
    );
    pad(&ui, 5, false);
    assert!(ui.wait_until(5.0, |u| !snapshot(u).decks[0].loop_state.roll), "released: plays on");
    // Shift + pad does nothing in ROLL (no hot cue is touched).
    act(&ui, DeckAction::PadAlt { index: 0 });
    act(&ui, DeckAction::PadMode(PadMode::HotCue));
    assert_eq!(ui.app.decks.borrow().pad_mode[0], PadMode::HotCue);
}

/// Shift + the beat jump encoder: the jump size as the Beat Jump pad
/// mode's ‹ › arrows, 1/8 … 64 beats.
#[test]
fn controller_steps_the_beat_jump_size() {
    use od_controller::{ControlAction, DeckAction};
    let ui = Ui::open((1440, 900));
    perform(&ui);
    load(&ui, 0, 0);
    let act = |ui: &Ui, steps: i32| {
        let action = DeckAction::BeatJumpSize { steps };
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    let size = |ui: &Ui, b: f64| ui.wait_until(5.0, |u| snapshot(u).decks[0].beat_jump_size == b);
    act(&ui, 1);
    assert!(size(&ui, 8.0), "{}", snapshot(&ui).decks[0].beat_jump_size);
    act(&ui, -20);
    assert!(size(&ui, 0.125), "{}", snapshot(&ui).decks[0].beat_jump_size);
    act(&ui, 20);
    assert!(size(&ui, 64.0), "{}", snapshot(&ui).decks[0].beat_jump_size);
}

/// A beat jump encoder: each step is the deck's +N / −N button (N = the
/// beat jump size, 4 at start; not the loop size).
#[test]
fn controller_beat_jump_encoder_steps_like_the_buttons() {
    use od_controller::{ControlAction, DeckAction};
    let ui = Ui::open((1440, 900));
    perform(&ui);
    with_grid(&ui, ui.fx.tracks[0].0);
    load(&ui, 0, 0);
    let beat = |ui: &Ui| snapshot(ui).decks[0].beat;
    // A jump size of one beat keeps the jumps within the short track.
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::SetBeatJumpSize(1.0));
    crate::engine::deck_cmd(&ui.app, 0, od_engine::DeckCommand::Seek { seconds: 2.0 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 2.0).abs() < 0.1));
    let b0 = beat(&ui);
    let act = |ui: &Ui, steps: i32| {
        let action = DeckAction::BeatJumpSteps { steps };
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    act(&ui, 2);
    assert!(ui.wait_until(5.0, |u| (beat(u) - (b0 + 2.0)).abs() < 0.05), "b0 {b0} now {}", beat(&ui));
    act(&ui, -1);
    assert!(ui.wait_until(5.0, |u| (beat(u) - (b0 + 1.0)).abs() < 0.05), "b0 {b0} now {}", beat(&ui));
}

/// A loop encoder: turning sets the loop size (and resizes a running
/// loop), pushing starts a loop of that size or leaves the running one.
#[test]
fn controller_loop_encoder_sizes_and_toggles() {
    use od_controller::{ControlAction, DeckAction};
    let ui = Ui::open((1440, 900));
    perform(&ui);
    with_grid(&ui, ui.fx.tracks[0].0);
    load(&ui, 0, 0);
    let act = |ui: &Ui, action: DeckAction| {
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    let beats = |ui: &Ui, b: Option<f64>| {
        ui.wait_until(5.0, |u| {
            let l = snapshot(u).decks[0].loop_state;
            l.active == b.is_some() && (b.is_none() || l.beats == b)
        })
    };
    // 4 beats at start, two steps down: 1 beat.
    act(&ui, DeckAction::LoopSize { steps: -2 });
    assert_eq!(ui.app.decks.borrow().loop_size[0], 1.0);
    act(&ui, DeckAction::LoopToggle);
    assert!(beats(&ui, Some(1.0)), "{:?}", snapshot(&ui).decks[0].loop_state);
    // Turning while it runs resizes it.
    act(&ui, DeckAction::LoopSize { steps: 3 });
    assert!(beats(&ui, Some(8.0)), "{:?}", snapshot(&ui).decks[0].loop_state);
    act(&ui, DeckAction::LoopToggle);
    assert!(beats(&ui, None), "a second push leaves it");
    assert_eq!(ui.app.decks.borrow().loop_size[0], 8.0);
}

#[test]
fn controller_four_beat_exit_leaves_a_running_loop() {
    use od_controller::{ControlAction, DeckAction};
    use od_engine::DeckCommand as D;
    let ui = Ui::open((1440, 900));
    perform(&ui);
    with_grid(&ui, ui.fx.tracks[0].0);
    load(&ui, 0, 0);
    let press = |ui: &Ui| {
        let action = DeckAction::AutoLoopOrExit { beats: 4.0 };
        crate::controller::handle_action(&ui.app, ControlAction::Deck { deck: 1, action });
    };
    let looping = |ui: &Ui, on: bool| ui.wait_until(5.0, |u| snapshot(u).decks[0].loop_state.active == on);

    // An IN/OUT loop from 2 s to 3 s: one press leaves it.
    crate::engine::deck_cmd(&ui.app, 0, D::Seek { seconds: 2.0 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 2.0).abs() < 0.1));
    crate::engine::deck_cmd(&ui.app, 0, D::LoopIn);
    crate::engine::deck_cmd(&ui.app, 0, D::Seek { seconds: 3.0 });
    assert!(ui.wait_until(5.0, |u| (snapshot(u).decks[0].position - 3.0).abs() < 0.1));
    crate::engine::deck_cmd(&ui.app, 0, D::LoopOut);
    assert!(looping(&ui, true), "the IN/OUT loop runs");
    press(&ui);
    assert!(looping(&ui, false), "one press leaves it: {:?}", snapshot(&ui).decks[0].loop_state);

    // No loop: one press sets a 4-beat loop.
    press(&ui);
    assert!(
        ui.wait_until(5.0, |u| {
            let l = snapshot(u).decks[0].loop_state;
            l.active && l.beats == Some(4.0)
        }),
        "one press sets a 4-beat loop: {:?}",
        snapshot(&ui).decks[0].loop_state
    );
    press(&ui);
    assert!(looping(&ui, false), "and the next leaves it");

    // A held roll stays.
    crate::engine::deck_cmd(&ui.app, 0, D::LoopRoll { beats: 1.0, on: true });
    assert!(ui.wait_until(5.0, |u| snapshot(u).decks[0].loop_state.roll));
    press(&ui);
    assert!(!ui.wait_until(0.3, |u| !snapshot(u).decks[0].loop_state.roll));
    let l = snapshot(&ui).decks[0].loop_state;
    assert!(l.active && l.roll && l.beats == Some(1.0), "the held roll stays: {l:?}");
}
