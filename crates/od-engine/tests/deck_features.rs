//! Offline-render tests for key shift / key sync, keyboard and slicer pad
//! modes, hot cue banks, censor, beat jump size, auto cue and loops.

mod common;

use common::*;
use od_core::{Beatgrid, Cue, Mode, MusicalKey, TrackId};
use od_decode::DecodedAudio;
use od_engine::*;

fn decode_pos(sample: f32) -> f64 {
    sample as f64 * RAMP_SCALE as f64
}

fn semis(f: f64, st: f64) -> f64 {
    f * 2f64.powf(st / 12.0)
}

#[test]
fn key_shift_octave_doubles_the_pitch() {
    if !keylock::Stretcher::AVAILABLE {
        return;
    }
    for keylock in [true, false] {
        let mut rig = Rig::new(2);
        rig.deck(0, DeckCommand::Load(sine_track(1, 20.0, 500.0, 0.5, 120.0)));
        rig.deck(0, DeckCommand::SetTempoRange(TempoRange::Sixteen));
        rig.deck(0, DeckCommand::SetTempoFader(0.5)); // +8 %
        rig.deck(0, DeckCommand::SetKeylock(keylock));
        rig.deck(0, DeckCommand::SetKeyShift(12.0));
        rig.deck(0, DeckCommand::Play);
        rig.render(150);
        let out = rig.render(300);
        let want = if keylock { 1000.0 } else { 1080.0 };
        let f = peak_freq(&out, want * 0.8, want * 1.2);
        assert!(
            (f - want).abs() / want < 0.005,
            "keylock {keylock}: {f} vs {want}"
        );
        let st = rig.state().decks[0];
        let expect_pos = 450.0 * BLOCK as f64 * 1.08 / SR as f64;
        assert!(
            (st.position - expect_pos).abs() < 1e-6,
            "position follows tempo"
        );
        let pitch = if keylock {
            12.0
        } else {
            12.0 + 12.0 * 1.08f64.log2()
        };
        assert!((st.pitch_semitones as f64 - pitch).abs() < 1e-3);
    }
}

/// Deck 0 (master, C major = 8B) and deck 1 with key `k`, both playing.
fn key_sync_rig(k: Option<MusicalKey>, keylock: bool, fader: f32) -> Rig {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 20.0, 500.0, 0.5, 120.0)));
    rig.deck(
        0,
        DeckCommand::SetTrackKey(Some(MusicalKey::new(0, Mode::Major))),
    );
    rig.deck(1, DeckCommand::Load(sine_track(2, 20.0, 500.0, 0.5, 120.0)));
    rig.deck(1, DeckCommand::SetTrackKey(k));
    rig.deck(1, DeckCommand::SetKeylock(keylock));
    rig.deck(1, DeckCommand::SetTempoFader(fader));
    rig.send(Command::SetMasterDeck(Some(0)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Channel(0, ChannelCommand::SetFader(0.0)));
    rig
}

#[test]
fn key_sync_shifts_to_the_nearest_compatible_key() {
    if !keylock::Stretcher::AVAILABLE {
        return;
    }
    let key = |tonic, mode| Some(MusicalKey::new(tonic, mode));
    // (follower key, follower keylock, fader, expected shift); master C (8B).
    let cases = [
        (key(7, Mode::Major), true, 0.0f32, 0.0f64),  // G (9B): already compatible
        (key(4, Mode::Minor), true, 0.0, 0.0),        // Em (9A): compatible
        (key(5, Mode::Major), true, 0.0, 0.0),        // F (7B): compatible
        (key(2, Mode::Minor), true, 0.0, 0.0),        // Dm (7A): compatible
        (key(9, Mode::Minor), true, 0.0, 0.0),        // Am (8A): relative
        (key(2, Mode::Major), true, 0.0, -2.0),       // D (10B) → C
        (key(1, Mode::Major), true, 0.0, -1.0),       // Db (3B) → C
        (key(0, Mode::Minor), true, 0.0, 2.0),        // Cm (5A) → Dm (7A)
        (key(6, Mode::Major), true, 0.0, 1.0),        // F# (2B) → G (9B)
        // Without keylock the +6 % tempo raises the pitch ~1.01 st: D sounds
        // as ~Eb (5B); +2 st makes it ~F (7B), compatible with C (8B).
        (key(2, Mode::Major), false, 0.6, 2.0),
    ];
    for (k, keylock, fader, shift) in cases {
        let mut rig = key_sync_rig(k, keylock, fader);
        rig.deck(1, DeckCommand::SetKeySync(true));
        rig.render(400);
        let st = rig.state().decks[1];
        assert!(st.key_sync);
        assert!(
            (st.key_shift as f64 - shift).abs() < 1e-3,
            "{k:?}: shift {}",
            st.key_shift
        );
        // The audible pitch moved by the shift (plus the tempo without keylock).
        let out = rig.render(300);
        let tempo_st = if keylock { 0.0 } else { 12.0 * 1.06f64.log2() };
        let want = semis(500.0, shift + tempo_st);
        let f = peak_freq(&out, want * 0.85, want * 1.15);
        assert!((f - want).abs() / want < 0.005, "{k:?}: {f} vs {want}");
        // Turning key sync off ramps back to ±0.
        rig.deck(1, DeckCommand::SetKeySync(false));
        rig.render(400);
        let st = rig.state().decks[1];
        assert!(!st.key_sync);
        assert_eq!(st.key_shift, 0.0, "{k:?}: off");
        // Setting a shift by hand ends key sync.
        rig.deck(1, DeckCommand::SetKeySync(true));
        rig.deck(1, DeckCommand::SetKeyShift(1.0));
        rig.render(1);
        assert!(!rig.state().decks[1].key_sync);
    }
}

#[test]
fn key_sync_is_computed_once_and_reset_on_load() {
    if !keylock::Stretcher::AVAILABLE {
        return;
    }
    let key = |tonic, mode| Some(MusicalKey::new(tonic, mode));
    // D, key sync on: −2.
    let mut rig = key_sync_rig(key(2, Mode::Major), true, 0.0);
    rig.deck(1, DeckCommand::SetKeySync(true));
    rig.render(400);
    assert_eq!(rig.state().decks[1].key_shift, -2.0);
    // The master moves to G (9B): D shifted −2 is C (8B), compatible, so
    // the shift stays.
    rig.deck(0, DeckCommand::SetTrackKey(key(7, Mode::Major)));
    rig.render(400);
    assert_eq!(rig.state().decks[1].key_shift, -2.0);
    // Follower tempo changes do not recompute while key sync stays on.
    rig.deck(1, DeckCommand::SetTempoFader(0.3));
    rig.render(100);
    assert_eq!(rig.state().decks[1].key_shift, -2.0);
    // Loading a new track ends key sync and resets its shift.
    rig.deck(1, DeckCommand::Load(sine_track(3, 20.0, 500.0, 0.5, 120.0)));
    rig.render(1);
    let st = rig.state().decks[1];
    assert!(!st.key_sync);
    assert_eq!(st.key_shift, 0.0);

    // A manual key shift survives loading another track.
    rig.deck(1, DeckCommand::SetKeyShift(3.0));
    rig.deck(1, DeckCommand::Load(sine_track(4, 20.0, 500.0, 0.5, 120.0)));
    rig.render(1);
    assert_eq!(rig.state().decks[1].key_shift, 3.0);
}

#[test]
fn keyboard_pads_play_the_hot_cue_at_semitone_offsets() {
    if !keylock::Stretcher::AVAILABLE {
        return;
    }
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 20.0, 500.0, 0.5, 120.0)));
    rig.deck(
        0,
        DeckCommand::SetHotCueAt {
            slot: 0,
            start: 2.0,
            loop_end: None,
        },
    );
    rig.deck(0, DeckCommand::Play);
    rig.render(100);
    rig.deck(
        0,
        DeckCommand::Keyboard {
            slot: 0,
            semitones: 7.0,
            pressed: true,
        },
    );
    rig.render(1);
    let st = rig.state().decks[0];
    assert!(
        (st.position - (2.0 + BLOCK as f64 / SR as f64)).abs() < 1e-6,
        "jumped at once: {}",
        st.position
    );
    assert_eq!(st.key_shift, 7.0);
    rig.deck(
        0,
        DeckCommand::Keyboard {
            slot: 0,
            semitones: 7.0,
            pressed: false,
        },
    );
    rig.render(150);
    let out = rig.render(300);
    let want = semis(500.0, 7.0);
    let f = peak_freq(&out, want * 0.9, want * 1.1);
    assert!((f - want).abs() / want < 0.005, "fifth up: {f}");
    assert!(rig.state().decks[0].playing, "playing on after release");
}

#[test]
fn hot_cue_banks() {
    let mut rig = Rig::new(2);
    let n = 10 * SR as usize;
    let cues = [Cue::hot(1, 1.0), Cue::hot(9, 2.0), Cue::hot(31, 3.0)];
    let t = TrackData::new(
        TrackId(1),
        DecodedAudio {
            sample_rate: SR,
            channels: 2,
            samples: vec![0.1; n * 2],
        },
        SR,
        Beatgrid::constant(120.0, 0.0, 1, 10.0),
        &cues,
        0.0,
    );
    rig.deck(0, DeckCommand::Load(t));
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(st.hot_cue_bank, 0);
    assert_eq!(st.hot_cues[1].map(|c| c.start), Some(1.0));
    assert_eq!(st.hot_cue_banks[1][1].map(|c| c.start), Some(2.0));
    assert_eq!(st.hot_cue_banks[3][7].map(|c| c.start), Some(3.0));

    rig.deck(0, DeckCommand::SetHotCueBank(1));
    rig.deck(
        0,
        DeckCommand::SetHotCueAt {
            slot: 0,
            start: 4.0,
            loop_end: None,
        },
    );
    rig.deck(
        0,
        DeckCommand::HotCue {
            slot: 1,
            pressed: true,
        },
    );
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(st.hot_cue_bank, 1);
    assert_eq!(st.hot_cues[0].map(|c| c.start), Some(4.0));
    assert!(st.hot_cue_banks[0][0].is_none(), "bank 0 untouched");
    assert!(
        (st.position - 2.0 - BLOCK as f64 / SR as f64).abs() < 1e-6,
        "bank 1 slot B = 2.0 s"
    );
    let set: Vec<_> = rig
        .engine
        .events()
        .filter_map(|e| match e {
            Event::HotCueSet {
                bank, slot, cue, ..
            } => Some((bank, slot, cue.start)),
            _ => None,
        })
        .collect();
    assert_eq!(set, vec![(1, 0, 4.0)]);
    rig.deck(0, DeckCommand::SetHotCueBank(0));
    rig.render(1);
    assert!(rig.state().decks[0].hot_cues[0].is_none());
}

#[test]
fn timed_censor_ends_after_its_beats() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(false));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(375); // 48 000 frames
    // Two beats at 120 BPM = 1 s = 48 000 frames.
    rig.deck(0, DeckCommand::CensorFor { beats: 2.0 });
    rig.render(370); // 47 360 frames: still censoring
    assert!(rig.state().decks[0].censor);
    rig.render(10);
    let st = rig.state().decks[0];
    assert!(!st.censor && !st.reverse, "ended after two beats");
    // Resumed where playback would be (slip).
    assert!(
        (st.position * 48_000.0 - (48_000.0 + 380.0 * 128.0)).abs() < 200.0,
        "position {}",
        st.position * 48_000.0
    );
}

#[test]
fn censor_reverses_and_resumes_where_playback_would_be() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(false));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(375); // 48 000 frames
    rig.deck(0, DeckCommand::Censor(true));
    let out = rig.render(100);
    // Plays backwards from 48 000.
    for k in [10usize, 5000, 12_000] {
        let p = decode_pos(out[k * 2]);
        assert!(
            (p - (48_000.0 - k as f64)).abs() < 0.01,
            "reverse at {k}: {p}"
        );
    }
    let st = rig.state().decks[0];
    assert!(st.censor && st.reverse && !st.slip);
    rig.deck(0, DeckCommand::Censor(false));
    let out = rig.render(1);
    let resumed = decode_pos(out[0]);
    assert!(
        (resumed - (48_000.0 + 12_800.0)).abs() < 0.01,
        "resumed at {resumed}"
    );
    let st = rig.state().decks[0];
    assert!(!st.censor && !st.reverse);
}

#[test]
fn quantized_censor_waits_for_next_beat_and_resumes_in_phase() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(true));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Play);
    // 1 beat at 120 BPM = 24 000 frames. Advance to beat 1.602083 (38 450
    // frames) so beat 2.0 (48 000) lands mid-block (74 * 128 + 78 frames ahead).
    rig.render(300); // 38 400 frames
    rig.block(50); // 38 450 frames
    rig.deck(0, DeckCommand::Censor(true));

    // Before beat 2.0: still playing forward, not yet reversing.
    let pre = rig.render(70); // 8 960 frames -> 47 410
    assert!(
        (decode_pos(pre[0]) - 38_450.0).abs() < 0.01,
        "starts forward: {}",
        decode_pos(pre[0])
    );
    assert!(
        (decode_pos(pre[8_959 * 2]) - 47_409.0).abs() < 0.01,
        "still forward before beat 2: {}",
        decode_pos(pre[8_959 * 2])
    );
    assert!(!rig.state().decks[0].reverse);

    // Crosses beat 2.0 at frame 590 of this render (4 blocks + 78 frames).
    let cross = rig.render(30); // 3 840 frames
    assert!(
        (decode_pos(cross[580 * 2]) - 47_990.0).abs() < 0.01,
        "forward just before beat 2: {}",
        decode_pos(cross[580 * 2])
    );
    assert!(
        (decode_pos(cross[590 * 2]) - 48_000.0).abs() < 0.01,
        "turns at beat 2: {}",
        decode_pos(cross[590 * 2])
    );
    assert!(
        (decode_pos(cross[600 * 2]) - 47_990.0).abs() < 0.01,
        "reverses after beat 2: {}",
        decode_pos(cross[600 * 2])
    );
    let st = rig.state().decks[0];
    assert!(st.censor && st.reverse && !st.slip);

    // Release returns to where playback would have been (in phase).
    rig.deck(0, DeckCommand::Censor(false));
    let out = rig.render(1);
    let want = 38_450.0 + 100.0 * BLOCK as f64;
    assert!(
        (decode_pos(out[0]) - want).abs() < 0.01,
        "resumed at {}, want {want}",
        decode_pos(out[0])
    );
    let st = rig.state().decks[0];
    assert!(!st.censor && !st.reverse);
}

#[test]
fn quantized_censor_starts_immediately_when_nearest_beat_is_behind() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(true));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Seek { seconds: 1.3 * 0.5 }); // beat 1.3 = 31 200 frames
    rig.deck(0, DeckCommand::Play);
    rig.deck(0, DeckCommand::Censor(true));
    let out = rig.render(10);
    assert!(
        (decode_pos(out[10 * 2]) - (31_200.0 - 10.0)).abs() < 0.01,
        "immediate reverse at beat 1.3: {}",
        decode_pos(out[10 * 2])
    );
    let st = rig.state().decks[0];
    assert!(st.censor && st.reverse);
}

#[test]
fn quantized_censor_released_before_beat_cancels_cleanly() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(true));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(300); // beat 1.6 = 38 400 frames
    rig.deck(0, DeckCommand::Censor(true));
    rig.render(20); // 2 560 frames (still before beat 2.0)
    rig.deck(0, DeckCommand::Censor(false));
    let out = rig.render(80); // crosses beat 2.0
    let last = 80 * BLOCK - 1;
    let want = 38_400.0 + (20 * BLOCK + last) as f64;
    assert!(
        (decode_pos(out[last * 2]) - want).abs() < 0.01,
        "never reversed: got {} want {want}",
        decode_pos(out[last * 2])
    );
    let st = rig.state().decks[0];
    assert!(!st.censor && !st.reverse);
}

#[test]
fn quantized_reverse_toggle_returns_in_phase_without_slip() {
    let mut rig = Rig::new(2);
    rig.send(Command::SetQuantize(true));
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::SetSlip(false));
    rig.deck(0, DeckCommand::Play);
    rig.render(300); // beat 1.6 = 38 400 frames
    rig.deck(0, DeckCommand::SetReverse(true));
    // 75 blocks forward to beat 2.0 (48 000), then 25 blocks backwards (to 44 800).
    let out = rig.render(100);
    assert!(
        (decode_pos(out[10 * 2]) - 38_410.0).abs() < 0.01,
        "forward before beat 2: {}",
        decode_pos(out[10 * 2])
    );
    let after_turn = 75 * BLOCK + 10;
    assert!(
        (decode_pos(out[after_turn * 2]) - (48_000.0 - 10.0)).abs() < 0.01,
        "reversed after beat 2: {}",
        decode_pos(out[after_turn * 2])
    );
    let st = rig.state().decks[0];
    assert!(st.reverse && !st.slip && !st.censor);

    // Toggling off with quantize on and slip off returns in phase.
    rig.deck(0, DeckCommand::SetReverse(false));
    let out = rig.render(1);
    let want = 38_400.0 + 100.0 * BLOCK as f64;
    assert!(
        (decode_pos(out[0]) - want).abs() < 0.01,
        "resumed at {}, want {want}",
        decode_pos(out[0])
    );
    let st = rig.state().decks[0];
    assert!(!st.reverse);
}

#[test]
fn search_runs_the_playhead_fast_while_held() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(ramp_track(1, 30.0, 120.0)));
    rig.deck(0, DeckCommand::Seek { seconds: 10.0 });
    // Paused deck: FF moves at 4x real time and is audible.
    rig.deck(0, DeckCommand::Search(4.0));
    let out = rig.render(375); // one second
    assert!(
        (rig.state().decks[0].position - 14.0).abs() < 0.01,
        "{}",
        rig.state().decks[0].position
    );
    assert!(out.iter().any(|s| *s != 0.0));
    // Release: stays where search left it, still paused.
    rig.deck(0, DeckCommand::Search(0.0));
    rig.render(375);
    let st = rig.state().decks[0];
    assert!(!st.playing && (st.position - 14.0).abs() < 0.01);
    // REW while playing, then playback continues at 1x from there.
    rig.deck(0, DeckCommand::Play);
    rig.deck(0, DeckCommand::Search(-4.0));
    rig.render(375);
    assert!(
        (rig.state().decks[0].position - 10.0).abs() < 0.02,
        "{}",
        rig.state().decks[0].position
    );
    rig.deck(0, DeckCommand::Search(0.0));
    rig.render(375);
    assert!(
        (rig.state().decks[0].position - 11.0).abs() < 0.02,
        "{}",
        rig.state().decks[0].position
    );
}

#[test]
fn beat_jump_size_setting() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(ramp_track(1, 30.0, 120.0)));
    rig.deck(0, DeckCommand::Seek { seconds: 10.0 });
    rig.deck(0, DeckCommand::SetBeatJumpSize(8.0));
    rig.deck(0, DeckCommand::BeatJumpStep { forward: true });
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(st.beat_jump_size, 8.0);
    assert!((st.position - 14.0).abs() < 1e-9);
    rig.deck(0, DeckCommand::SetBeatJumpSize(0.5));
    rig.deck(0, DeckCommand::BeatJumpStep { forward: false });
    rig.render(1);
    assert!((rig.state().decks[0].position - 13.75).abs() < 1e-9);
}

fn silence_then_tone(id: i64, cues: &[Cue]) -> std::sync::Arc<TrackData> {
    let n = 10 * SR as usize;
    let mut s = vec![0f32; n * 2];
    for i in SR as usize..n {
        let v = (std::f64::consts::TAU * 440.0 * i as f64 / SR as f64).sin() as f32 * 0.5;
        s[i * 2] = v;
        s[i * 2 + 1] = v;
    }
    TrackData::new(
        TrackId(id),
        DecodedAudio {
            sample_rate: SR,
            channels: 2,
            samples: s,
        },
        SR,
        Beatgrid::constant(120.0, 0.0, 1, 10.0),
        cues,
        0.0,
    )
}

#[test]
fn auto_cue_on_load() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::SetAutoCue(true));
    rig.deck(0, DeckCommand::Load(silence_then_tone(1, &[])));
    rig.render(1);
    let st = rig.state().decks[0];
    assert!(st.auto_cue);
    // First sample above −54 dBFS of a 440 Hz sine starting at 1 s.
    assert!(
        (st.position - 1.0).abs() < 0.0002,
        "first sound {}",
        st.position
    );
    assert_eq!(st.cue_point, st.position);

    rig.deck(
        0,
        DeckCommand::Load(silence_then_tone(2, &[Cue::memory(2.5)])),
    );
    rig.render(1);
    assert_eq!(rig.state().decks[0].position, 2.5, "first memory cue");

    rig.deck(0, DeckCommand::SetAutoCue(false));
    rig.deck(
        0,
        DeckCommand::Load(silence_then_tone(3, &[Cue::memory(2.5)])),
    );
    rig.render(1);
    assert_eq!(rig.state().decks[0].position, 0.0, "auto cue off");
}

#[test]
fn active_loop_engages_sample_accurately() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::SetActiveLoop(Some((1.0, 1.5))));
    rig.deck(0, DeckCommand::Play);
    let blocks = 1000; // 128 000 frames
    let out = rig.render(blocks);
    for k in 0..blocks * BLOCK {
        let want = if k < 48_000 {
            k
        } else {
            48_000 + (k - 48_000) % 24_000
        };
        let got = decode_pos(out[k * 2]);
        assert!(
            (got - want as f64).abs() < 1e-3,
            "frame {k}: {got} vs {want}"
        );
    }
    let st = rig.state().decks[0];
    assert!(st.loop_state.active);
    assert_eq!(st.active_loop, Some((1.0, 1.5)));
    // Re-loading disarms it.
    rig.deck(0, DeckCommand::Load(ramp_track(2, 20.0, 120.0)));
    rig.render(1);
    assert_eq!(rig.state().decks[0].active_loop, None);
}

#[test]
fn saved_loops_are_recalled() {
    let mut rig = Rig::new(2);
    let mut loop1 = Cue::memory(3.0);
    loop1.loop_end = Some(3.5);
    let mut loop2 = Cue::memory(5.0);
    loop2.loop_end = Some(5.25);
    let n = 10 * SR as usize;
    let t = TrackData::new(
        TrackId(1),
        DecodedAudio {
            sample_rate: SR,
            channels: 2,
            samples: vec![0.1; n * 2],
        },
        SR,
        Beatgrid::constant(120.0, 0.0, 1, 10.0),
        &[Cue::memory(1.0), loop1, loop2],
        0.0,
    );
    rig.deck(0, DeckCommand::Load(t));
    rig.deck(0, DeckCommand::SavedLoop(MemoryCueJump::Index(1)));
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(
        (st.loop_state.start, st.loop_state.end),
        (Some(5.0), Some(5.25))
    );
    assert!(st.loop_state.active && st.position == 5.0);
    rig.deck(0, DeckCommand::SavedLoop(MemoryCueJump::Previous));
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(
        (st.loop_state.start, st.loop_state.end),
        (Some(3.0), Some(3.5))
    );
    assert_eq!(st.cue_point, 3.0);
    // Auto beat loops go up to 512 beats.
    rig.deck(0, DeckCommand::AutoLoop { beats: 64.0 });
    rig.render(1);
    assert_eq!(rig.state().decks[0].loop_state.beats, Some(64.0));
}

/// A roll catches the beat it is pressed on: with QUANTIZE on it starts on
/// the grid line *closest* to the press, exactly as LOOP does, instead of on
/// the line before it (which made the roll replay the hit later).
#[test]
fn a_roll_starts_on_the_nearest_grid_line() {
    // 120 BPM: one beat every 0.5 s.
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.send(Command::SetQuantize(true));
    rig.deck(0, DeckCommand::Seek { seconds: 0.8 }); // beat 1.6
    rig.render(1);
    rig.deck(
        0,
        DeckCommand::LoopRoll {
            beats: 1.0,
            on: true,
        },
    );
    rig.render(1);
    let st = rig.state().decks[0];
    assert_eq!(
        (st.loop_state.start, st.loop_state.end),
        (Some(1.0), Some(1.5)),
        "roll starts on beat 2, the nearest line, not on beat 1"
    );
    assert!(st.loop_state.roll && st.loop_state.active);
}

#[test]
fn slicer_retriggers_slices_on_the_grid() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(ramp_track(1, 20.0, 120.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(1744); // 223 232 frames = beat 9.301
    let at = 1744 * BLOCK;
    rig.deck(
        0,
        DeckCommand::Slicer(SlicerCommand::Enable {
            beats: 8.0,
            loop_mode: false,
        }),
    );
    rig.render(1);
    let st = rig.state().decks[0].slicer;
    assert!(st.active && st.start == 4.0 && st.end == 8.0, "{st:?}");
    assert_eq!(st.current, 1);

    rig.deck(
        0,
        DeckCommand::Slicer(SlicerCommand::Pad {
            slice: 2,
            pressed: true,
        }),
    );
    let held_blocks = 400; // 51 200 frames: more than two slice lengths
    let out = rig.render(held_blocks);
    // Same phase within slice 2 (beats 10..11 = frames 240 000..264 000).
    let phase = (at + BLOCK) as f64 - 8.0 * 24_000.0;
    let first = decode_pos(out[0]);
    assert!(
        (first - (240_000.0 + phase % 24_000.0)).abs() < 0.01,
        "first {first}"
    );
    let mut wraps = 0;
    for k in 0..held_blocks * BLOCK {
        let p = decode_pos(out[k * 2]);
        assert!(
            (240_000.0..264_000.0).contains(&p),
            "inside the slice at {k}: {p}"
        );
        if k > 0 {
            let prev = decode_pos(out[k * 2 - 2]);
            if p < prev {
                // Retrigger exactly at the slice boundary.
                assert!((prev - 263_999.0).abs() < 0.01 && (p - 240_000.0).abs() < 0.01);
                wraps += 1;
            }
        }
    }
    assert_eq!(wraps, 2);
    assert_eq!(rig.state().decks[0].slicer.held, Some(2));

    rig.deck(
        0,
        DeckCommand::Slicer(SlicerCommand::Pad {
            slice: 2,
            pressed: false,
        }),
    );
    let out = rig.render(1);
    let resumed = decode_pos(out[0]);
    let expect = (at + BLOCK + held_blocks * BLOCK) as f64;
    assert!(
        (resumed - expect).abs() < 0.01,
        "slip resume {resumed} vs {expect}"
    );
    let st = rig.state().decks[0];
    assert!(!st.loop_state.active && st.slicer.held.is_none());

    // The domain moves on with playback.
    rig.render(1000);
    let st = rig.state().decks[0].slicer;
    assert!(st.start == 8.0 && st.end == 12.0, "next domain {st:?}");

    // Loop mode loops the domain; disabling ends it.
    rig.deck(
        0,
        DeckCommand::Slicer(SlicerCommand::Enable {
            beats: 4.0,
            loop_mode: true,
        }),
    );
    rig.render(1);
    let st = rig.state().decks[0];
    assert!(st.loop_state.active && st.slicer.loop_mode);
    assert_eq!(
        (st.loop_state.start, st.loop_state.end),
        (Some(st.slicer.start), Some(st.slicer.end))
    );
    rig.deck(0, DeckCommand::Slicer(SlicerCommand::Disable));
    rig.render(1);
    let st = rig.state().decks[0];
    assert!(!st.loop_state.active && !st.slicer.active);
}

/// Imported grids store beat times to the millisecond: the BPM readout
/// shows the grid's stated tempo and stays steady while playing.
#[test]
fn bpm_readout_is_steady_on_millisecond_grids() {
    let mut grid = Beatgrid::constant(137.9, 0.05, 1, 20.0);
    for b in &mut grid.beats {
        b.time = (b.time * 1000.0).round() / 1000.0;
    }
    let n = 20 * SR as usize;
    let track = TrackData::new(
        TrackId(1),
        DecodedAudio {
            sample_rate: SR,
            channels: 2,
            samples: vec![0.1; n * 2],
        },
        SR,
        grid,
        &[],
        0.0,
    );
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(track));
    rig.deck(0, DeckCommand::Play);
    for _ in 0..40 {
        rig.render(10);
        let bpm = rig.state().decks[0].bpm;
        assert!((bpm - 137.9).abs() < 1e-9, "readout {bpm}");
    }
}

/// Session restore: a loop is set back exactly as it was, engaged or only
/// remembered for RELOOP.
#[test]
fn set_loop_restores_a_loop_as_it_was() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 20.0, 500.0, 0.5, 120.0)));
    rig.deck(0, DeckCommand::Seek { seconds: 4.2 });
    rig.deck(0, DeckCommand::SetLoop { start: 4.0, end: 6.0, active: true });
    rig.deck(0, DeckCommand::Play);
    rig.render(1200); // 3.2 s at 128-frame blocks
    let st = rig.state().decks[0];
    assert!(st.loop_state.active);
    assert!((st.loop_state.start.unwrap() - 4.0).abs() < 1e-9);
    assert!((st.loop_state.end.unwrap() - 6.0).abs() < 1e-9);
    assert!(st.position >= 4.0 && st.position < 6.0, "stays in the loop: {}", st.position);

    rig.deck(1, DeckCommand::Load(sine_track(2, 20.0, 500.0, 0.5, 120.0)));
    rig.deck(1, DeckCommand::SetLoop { start: 1.0, end: 2.0, active: false });
    rig.render(2);
    let st = rig.state().decks[1];
    assert!(!st.loop_state.active, "remembered, not engaged");
    assert_eq!(st.loop_state.start, Some(1.0));
    assert_eq!(st.loop_state.end, Some(2.0));
}

/// With keylock the stretcher's feed runs ahead of the playhead and wraps
/// in the loop first: leaving or doubling the loop must not leave the audio
/// a loop length behind the playhead (and the waveform).
#[test]
fn keylock_audio_follows_the_playhead_after_a_loop() {
    if !keylock::Stretcher::AVAILABLE {
        return;
    }
    // 400 Hz up to 2.5 s, 700 Hz up to 3.0 s, 1000 Hz after.
    let n = 5 * SR as usize;
    let s = (0..n)
        .flat_map(|i| {
            let t = i as f64 / SR as f64;
            let f = if t < 2.5 {
                400.0
            } else if t < 3.0 {
                700.0
            } else {
                1000.0
            };
            let v = (std::f64::consts::TAU * f * t).sin() as f32 * 0.5;
            [v, v]
        })
        .collect();
    let track = track_from(1, s, 120.0, 0.0);
    // (command near the loop end, playhead to listen at, expected tone)
    for (name, cmd, at, want) in [
        ("exit", DeckCommand::LoopExit, 3.4, 1000.0),
        ("double", DeckCommand::LoopDouble, 2.8, 700.0),
    ] {
        let mut rig = Rig::new(2);
        rig.deck(0, DeckCommand::Load(track.clone()));
        rig.deck(0, DeckCommand::SetTempoRange(TempoRange::Sixteen));
        rig.deck(0, DeckCommand::SetTempoFader(0.5)); // +8 %
        rig.deck(0, DeckCommand::SetKeylock(true));
        rig.deck(0, DeckCommand::Play);
        while rig.state().decks[0].position < 2.1 {
            rig.render(1);
        }
        rig.deck(
            0,
            DeckCommand::SetLoop {
                start: 2.0,
                end: 2.5,
                active: true,
            },
        );
        // A few passes, then stop just before the loop end: the feed has
        // wrapped back to the loop start already.
        rig.render(1500);
        while rig.state().decks[0].position < 2.45 {
            rig.render(1);
        }
        rig.deck(0, cmd);
        while rig.state().decks[0].position < at {
            rig.render(1);
        }
        let out = rig.render(20);
        let level = |f| tone_level(&out, f);
        let others = [400.0, 700.0, 1000.0].into_iter().filter(|&f| f != want);
        for f in others {
            assert!(
                level(want) > 4.0 * level(f),
                "{name}: {want} Hz {:.3} vs {f} Hz {:.3}",
                level(want),
                level(f)
            );
        }
    }
}

/// Loading a track must not take master from the deck that is playing.
/// A master choice sticks until that deck loads or unloads; otherwise the
/// playing deck, synced to the old master, jumps to the new track's tempo.
#[test]
fn loading_a_track_leaves_the_playing_deck_as_master() {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 30.0, 300.0, 0.3, 128.0)));
    rig.deck(1, DeckCommand::Load(sine_track(2, 30.0, 300.0, 0.3, 124.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(10);
    rig.send(Command::SetMasterDeck(Some(0)));
    rig.deck(0, DeckCommand::Pause);
    rig.deck(1, DeckCommand::SetSync(true));
    rig.deck(1, DeckCommand::Play);
    rig.render(20);
    let before = rig.state().decks[1].bpm;
    assert!(before > 0.0);

    rig.deck(0, DeckCommand::Unload);
    rig.render(4);
    rig.deck(0, DeckCommand::Load(sine_track(3, 30.0, 300.0, 0.3, 100.0)));
    rig.render(20);
    let st = rig.state();
    assert_eq!(st.master_deck, Some(1), "the playing deck stays master");
    assert!(
        (st.decks[1].bpm - before).abs() < 1e-4,
        "playing tempo {} moved to {}",
        before,
        st.decks[1].bpm
    );
    assert!(!st.decks[0].is_master);

    // The master key still names a deck after that load.
    rig.send(Command::SetMasterDeck(Some(0)));
    rig.render(4);
    assert_eq!(rig.state().master_deck, Some(0));
}

// ----- Tempo Blend -------------------------------------------------------

fn blend_rig(bpm_a: f64, bpm_b: f64) -> Rig {
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 30.0, 400.0, 0.3, bpm_a)));
    rig.deck(1, DeckCommand::Load(sine_track(2, 30.0, 500.0, 0.3, bpm_b)));
    rig.send(Command::Channel(0, ChannelCommand::SetCrossfaderAssign(XfAssign::A)));
    rig.send(Command::Channel(1, ChannelCommand::SetCrossfaderAssign(XfAssign::B)));
    rig
}

#[test]
fn tempo_blend_linear_interp_dead_zones_and_fader_untouched() {
    let mut rig = blend_rig(120.0, 140.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(-1.0)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.render(60);

    // Dead zone at A end (u = 0.035 <= 0.04): exact A BPM, fader untouched.
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(-0.93)));
    rig.render(60);
    let st = rig.state();
    assert!((st.decks[0].bpm - 120.0).abs() < 0.05, "A dead zone: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 120.0).abs() < 0.05, "B at A dead zone: {}", st.decks[1].bpm);
    assert_eq!(st.decks[0].tempo_fader, 0.0);
    assert_eq!(st.decks[1].tempo_fader, 0.0);
    assert!(st.tempo_blend);

    // Midpoint (u = 0.5, t = 0.5): 130.0 BPM.
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.render(80);
    let st = rig.state();
    assert!((st.decks[0].bpm - 130.0).abs() < 0.05, "A mid: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 130.0).abs() < 0.05, "B mid: {}", st.decks[1].bpm);
    assert_eq!(st.decks[0].tempo_fader, 0.0);
    assert_eq!(st.decks[1].tempo_fader, 0.0);

    // Dead zone at B end (u = 0.97 >= 0.96): exact B BPM and master handover to B.
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.94)));
    rig.render(80);
    let st = rig.state();
    assert!((st.decks[0].bpm - 140.0).abs() < 0.05, "A at B dead zone: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 140.0).abs() < 0.05, "B dead zone: {}", st.decks[1].bpm);
    assert_eq!(st.master_deck, Some(1), "master hands over cleanly to B");
    assert_eq!(st.decks[0].tempo_fader, 0.0);
    assert_eq!(st.decks[1].tempo_fader, 0.0);
}

#[test]
fn tempo_blend_phase_lock() {
    let mut rig = blend_rig(120.0, 130.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(-1.0)));
    rig.deck(0, DeckCommand::Play);
    rig.render(35); // offset deck 0 by ~0.2 beats
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.render(80);
    let st = rig.state();
    let p0 = st.decks[0].beat.rem_euclid(1.0);
    let p1 = st.decks[1].beat.rem_euclid(1.0);
    let mut err = (p0 - p1).abs();
    if err > 0.5 {
        err = 1.0 - err;
    }
    assert!(err < 0.05, "phase locked during blend: err={err:.4}");
}

#[test]
fn tempo_blend_half_double_alignment() {
    let mut rig = blend_rig(70.0, 150.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.render(80);
    let st = rig.state();
    // 150 aligns to 75 relative to 70 -> midpoint 72.5 (A) and 145.0 (B).
    assert!((st.decks[0].bpm - 72.5).abs() < 0.05, "A half/double: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 145.0).abs() < 0.05, "B half/double: {}", st.decks[1].bpm);
}

#[test]
fn tempo_blend_idle_cases() {
    // 1. Crossfader off -> armed, idle.
    let mut rig = blend_rig(120.0, 140.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.send(Command::Mixer(MixerCommand::SetCrossfaderOn(false)));
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.render(40);
    let st = rig.state();
    assert!((st.decks[0].bpm - 120.0).abs() < 0.05);
    assert!((st.decks[1].bpm - 140.0).abs() < 0.05);

    // 2. Deck B has no beatgrid -> idle.
    let mut rig = Rig::new(2);
    rig.deck(0, DeckCommand::Load(sine_track(1, 30.0, 400.0, 0.3, 120.0)));
    let no_grid = TrackData::new(
        TrackId(2),
        DecodedAudio {
            samples: vec![0.0; SR as usize * 10 * 2],
            sample_rate: SR,
            channels: 2,
        },
        SR,
        Beatgrid::default(),
        &[],
        0.0,
    );
    rig.deck(1, DeckCommand::Load(no_grid));
    rig.send(Command::Channel(0, ChannelCommand::SetCrossfaderAssign(XfAssign::A)));
    rig.send(Command::Channel(1, ChannelCommand::SetCrossfaderAssign(XfAssign::B)));
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.render(40);
    assert!((rig.state().decks[0].bpm - 120.0).abs() < 0.05);
}

#[test]
fn tempo_blend_four_decks_and_thru() {
    let mut rig = Rig::new(4);
    rig.deck(0, DeckCommand::Load(sine_track(1, 30.0, 300.0, 0.2, 110.0)));
    rig.deck(1, DeckCommand::Load(sine_track(2, 30.0, 400.0, 0.2, 130.0)));
    rig.deck(2, DeckCommand::Load(sine_track(3, 30.0, 500.0, 0.2, 120.0)));
    rig.deck(3, DeckCommand::Load(sine_track(4, 30.0, 600.0, 0.2, 100.0)));
    rig.send(Command::Channel(0, ChannelCommand::SetCrossfaderAssign(XfAssign::A)));
    rig.send(Command::Channel(2, ChannelCommand::SetCrossfaderAssign(XfAssign::A)));
    rig.send(Command::Channel(1, ChannelCommand::SetCrossfaderAssign(XfAssign::B)));
    rig.send(Command::Channel(3, ChannelCommand::SetCrossfaderAssign(XfAssign::Thru)));
    // Deck 0 fader down, Deck 2 fader up -> main on A is Deck 2 (120 BPM).
    rig.send(Command::Channel(0, ChannelCommand::SetFader(0.0)));
    rig.send(Command::Channel(2, ChannelCommand::SetFader(1.0)));
    rig.send(Command::Channel(1, ChannelCommand::SetFader(1.0)));
    rig.send(Command::Channel(3, ChannelCommand::SetFader(1.0)));
    rig.send(Command::SetMasterDeck(Some(1))); // B is master, so A picks by fader > 0
    for d in 0..4 {
        rig.deck(d, DeckCommand::Play);
    }
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.render(80);
    let st = rig.state();
    assert!((st.decks[2].bpm - 125.0).abs() < 0.05, "main A (deck 2): {}", st.decks[2].bpm);
    assert!((st.decks[1].bpm - 125.0).abs() < 0.05, "main B (deck 1): {}", st.decks[1].bpm);
    assert!((st.decks[0].bpm - 110.0).abs() < 0.05, "non-main A (deck 0): {}", st.decks[0].bpm);
    assert!((st.decks[3].bpm - 100.0).abs() < 0.05, "thru deck 3 untouched: {}", st.decks[3].bpm);

    // Manually synced Thru deck follows blended master via SyncTarget.
    rig.deck(3, DeckCommand::SetSync(true));
    rig.render(40);
    assert!(
        (rig.state().decks[3].bpm - 125.0).abs() < 0.1,
        "synced thru deck follows blended master: {}",
        rig.state().decks[3].bpm
    );
}

#[test]
fn tempo_blend_ramp_off_mid_blend() {
    let mut rig = blend_rig(120.0, 140.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.render(80);
    assert!((rig.state().decks[0].bpm - 130.0).abs() < 0.05);

    // Turn off mid-mix: ramps back over ~100 ms instead of jumping in 1 block.
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(false)));
    rig.render(10); // ~27 ms
    let mid_bpm = rig.state().decks[0].bpm;
    assert!(
        mid_bpm > 121.0 && mid_bpm < 129.0,
        "ramping back smoothly at ~27 ms: {mid_bpm}"
    );
    rig.render(60); // > 100 ms total
    let st = rig.state();
    assert!((st.decks[0].bpm - 120.0).abs() < 0.05, "A back at 120: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 140.0).abs() < 0.05, "B back at 140: {}", st.decks[1].bpm);
}

#[test]
fn tempo_blend_pitch_fader_mid_blend() {
    let mut rig = blend_rig(120.0, 130.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(0.0)));
    rig.deck(0, DeckCommand::SetTempoRange(TempoRange::Eight));
    rig.deck(0, DeckCommand::Play);
    rig.deck(1, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    rig.render(80);
    assert!((rig.state().decks[0].bpm - 125.0).abs() < 0.05);

    // Move deck 0 pitch fader to +4% (base_bpm = 124.8) -> target = (124.8 + 130.0) / 2 = 127.4.
    rig.deck(0, DeckCommand::SetTempoFader(0.5));
    rig.render(80);
    let st = rig.state();
    assert!((st.decks[0].bpm - 127.4).abs() < 0.05, "A re-targeted: {}", st.decks[0].bpm);
    assert!((st.decks[1].bpm - 127.4).abs() < 0.05, "B re-targeted: {}", st.decks[1].bpm);
}

#[test]
fn tempo_blend_auto_start_quantized_on_next_bar() {
    let mut rig = blend_rig(120.0, 130.0);
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(-1.0)));
    rig.deck(0, DeckCommand::Play);
    rig.send(Command::Mixer(MixerCommand::SetTempoBlend(true)));
    // Advance deck 0 into bar 1 (around beat 0.5) with crossfader in A dead zone.
    rig.render(100);
    assert!(rig.state().decks[0].playing);
    assert!(!rig.state().decks[1].playing);

    // Move crossfader out of A dead zone: deck 1 queues for the next bar (downbeat).
    rig.send(Command::Mixer(MixerCommand::SetCrossfader(-0.5)));
    rig.render(2);
    let st = rig.state();
    assert!(
        !st.decks[1].playing,
        "stopped destination waits for the next bar instead of starting mid-bar"
    );
    assert!(
        st.decks[1].start_on_beat.is_some(),
        "destination has a quantized start_on_beat queued"
    );

    // Render past the next downbeat (~2 s at 120 BPM = 750 blocks of 128 @ 48 kHz).
    rig.render(800);
    let st = rig.state();
    assert!(st.decks[1].playing, "destination started automatically on next bar");
    assert!(
        (st.decks[0].bpm - st.decks[1].bpm).abs() < 0.1,
        "both decks blending together: {} vs {}",
        st.decks[0].bpm,
        st.decks[1].bpm
    );
}
