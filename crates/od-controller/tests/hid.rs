//! HID mapping tests driven by synthetic input reports, laid out as the
//! reports of the mapped unit (report ID first).

use od_controller::action::*;
use od_controller::mapping::Mapping;
use od_controller::session::ControllerSession;
use std::sync::Arc;

fn mx2() -> ControllerSession {
    let p = od_controller::bundled_mappings_dir().join("controllers/mx2.toml");
    ControllerSession::new(Arc::new(
        Mapping::load(&p).unwrap_or_else(|e| panic!("mx2: {e}")),
    ))
}

/// Report 0x01 (buttons) with the given (byte, bits) set.
fn buttons(set: &[(usize, u8)]) -> Vec<u8> {
    let mut r = vec![0u8; 15];
    r[0] = 0x01;
    for (i, b) in set {
        r[*i] |= b;
    }
    r
}

/// Report 0x02 (knobs and faders) with the given (byte, value) words.
fn knobs(set: &[(usize, u16)]) -> Vec<u8> {
    let mut r = vec![0u8; 53];
    r[0] = 0x02;
    for (i, v) in set {
        r[*i..*i + 2].copy_from_slice(&v.to_le_bytes());
    }
    r
}

/// Report 0x03 (platters) with the counters of deck 1 and deck 2.
fn platters(d1: u32, d2: u32) -> Vec<u8> {
    let mut r = vec![0u8; 20];
    r[0] = 0x03;
    r[0x08..0x0C].copy_from_slice(&d1.to_le_bytes());
    r[0x10..0x14].copy_from_slice(&d2.to_le_bytes());
    r
}

fn deck(deck: u8, action: DeckAction) -> ControlAction {
    ControlAction::Deck { deck, action }
}

#[test]
fn the_mapping_is_found_by_usb_ids_only() {
    let s = mx2();
    let m = s.mapping();
    assert!(m.is_hid());
    assert!(m.matches_usb(0x17CC, 0x2420));
    assert!(!m.matches_port("Traktor MX2 MIDI 1"));
    assert!(m.inputs.is_empty());
    assert!(!m.device().sources.is_empty());
}

#[test]
fn play_cue_and_sync_per_deck() {
    let mut s = mx2();
    // The first report is the starting point only.
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    let a = s.handle_hid_report(&buttons(&[(0x04, 0x20)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::PlayPause)]);
    assert!(
        s.handle_hid_report(&buttons(&[])).actions.is_empty(),
        "release of play"
    );
    let a = s.handle_hid_report(&buttons(&[(0x08, 0x04)])).actions;
    assert_eq!(a, vec![deck(2, DeckAction::CuePress)]);
    let a = s.handle_hid_report(&buttons(&[])).actions;
    assert_eq!(a, vec![deck(2, DeckAction::CueRelease)]);
    // Sync on both decks in one report.
    let a = s
        .handle_hid_report(&buttons(&[(0x02, 0x20), (0x06, 0x08)]))
        .actions;
    assert_eq!(
        a,
        vec![deck(1, DeckAction::Sync), deck(2, DeckAction::Sync)]
    );
}

#[test]
fn shift_sync_toggles_tempo_blend_on_both_decks() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    for (dk, shift, sync) in [
        (1u8, (0x02usize, 0x10u8), (0x02usize, 0x20u8)),
        (2u8, (0x06usize, 0x04u8), (0x06usize, 0x08u8)),
    ] {
        let a = s.handle_hid_report(&buttons(&[sync])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Sync)], "deck {dk} plain sync");
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
        s.handle_hid_report(&buttons(&[shift]));
        let a = s.handle_hid_report(&buttons(&[shift, sync])).actions;
        assert_eq!(a, vec![ControlAction::TempoBlendToggle], "deck {dk} shift+sync");
        s.handle_hid_report(&buttons(&[shift]));
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[sync])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Sync)], "deck {dk} plain sync after shift");
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    }
}

#[test]
fn a_button_held_while_connecting_is_no_press() {
    let mut s = mx2();
    assert!(
        s.handle_hid_report(&buttons(&[(0x04, 0x20)]))
            .actions
            .is_empty()
    );
    assert!(
        s.handle_hid_report(&buttons(&[(0x04, 0x20)]))
            .actions
            .is_empty()
    );
}

#[test]
fn faders_knobs_and_crossfader() {
    let mut s = mx2();
    let a = s
        .handle_hid_report(&knobs(&[(0x2B, 0x0FFF), (0x2F, 0x0800)]))
        .actions;
    assert!(
        a.contains(&ControlAction::Mixer {
            channel: 1,
            action: MixerAction::Fader(1.0)
        }),
        "{a:?}"
    );
    assert!(
        a.iter()
            .any(|x| matches!(x, ControlAction::Crossfader(v) if (v - 0.5).abs() < 0.01)),
        "{a:?}"
    );
    // Only what changed comes again.
    let a = s
        .handle_hid_report(&knobs(&[(0x2B, 0x0FF0), (0x2F, 0x0800)]))
        .actions;
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(matches!(
        a[0],
        ControlAction::Mixer {
            channel: 1,
            action: MixerAction::Fader(_)
        }
    ));
    let a = s
        .handle_hid_report(&knobs(&[(0x2B, 0x0FF0), (0x2F, 0x0800), (0x1D, 0x0FF0)]))
        .actions;
    assert!(
        matches!(
            a[..],
            [ControlAction::Mixer {
                channel: 2,
                action: MixerAction::EqHigh(_)
            }]
        ),
        "{a:?}"
    );
}

/// The loop encoders: turning counts in a nibble of report 0x01 (deck 1
/// low nibble of 0x0D, deck 2 high nibble of 0x0E) and changes the loop
/// size, wrapping past 0xF; pushing (0x0A bits 0x10 / 0x80) toggles the
/// loop.
#[test]
fn loop_encoders_size_and_toggle() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[(0x0D, 0x0F), (0x0E, 0x30)])).actions.is_empty());
    let a = s.handle_hid_report(&buttons(&[(0x0D, 0x00), (0x0E, 0x30)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::LoopSize { steps: 1 })]);
    let a = s.handle_hid_report(&buttons(&[(0x0D, 0x0E), (0x0E, 0x20)])).actions;
    assert!(a.contains(&deck(1, DeckAction::LoopSize { steps: -2 })), "{a:?}");
    assert!(a.contains(&deck(2, DeckAction::LoopSize { steps: -1 })), "{a:?}");
    let a = s
        .handle_hid_report(&buttons(&[(0x0A, 0x10 | 0x80), (0x0D, 0x0E), (0x0E, 0x20)]))
        .actions;
    assert!(a.contains(&deck(1, DeckAction::LoopToggle)), "{a:?}");
    assert!(a.contains(&deck(2, DeckAction::LoopToggle)), "{a:?}");
    // Releasing is no second toggle.
    let a = s.handle_hid_report(&buttons(&[(0x0D, 0x0E), (0x0E, 0x20)])).actions;
    assert!(!a.iter().any(|x| matches!(x, ControlAction::Deck { action: DeckAction::LoopToggle, .. })), "{a:?}");
}

/// The beat jump encoders: deck 1 in the high nibble of 0x0C (the browse
/// encoder has the low one), deck 2 in the low nibble of 0x0E (the loop
/// encoder has the high one); one jump step per count, push not mapped.
#[test]
fn beat_jump_encoders_step() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[(0x0C, 0xF5), (0x0E, 0x30)])).actions.is_empty());
    // Deck 1: 0xF -> 0x0 is one step forward; the browse nibble stays.
    let a = s.handle_hid_report(&buttons(&[(0x0C, 0x05), (0x0E, 0x30)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::BeatJumpSteps { steps: 1 })]);
    // Deck 2: one step back; the loop nibble stays.
    let a = s.handle_hid_report(&buttons(&[(0x0C, 0x05), (0x0E, 0x3F)])).actions;
    assert_eq!(a, vec![deck(2, DeckAction::BeatJumpSteps { steps: -1 })]);
}

/// With shift held, the beat jump encoder steps the beat jump size
/// instead of jumping.
#[test]
fn shift_and_beat_jump_encoder_set_the_jump_size() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[(0x0C, 0x30)])).actions.is_empty());
    // Deck 1 shift (0x02 bit 0x10) held, then two counts up.
    s.handle_hid_report(&buttons(&[(0x02, 0x10), (0x0C, 0x30)]));
    let a = s.handle_hid_report(&buttons(&[(0x02, 0x10), (0x0C, 0x50)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::BeatJumpSize { steps: 2 })], "{a:?}");
    // Shift let go: jumps again.
    s.handle_hid_report(&buttons(&[(0x0C, 0x50)]));
    let a = s.handle_hid_report(&buttons(&[(0x0C, 0x40)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::BeatJumpSteps { steps: -1 })], "{a:?}");
}

/// The pads play the deck's pad mode (pads 1-8 = index 0-7) on both
/// decks; with the deck's shift held a pad is the shifted pad (in HOT CUE:
/// delete).
#[test]
fn pads_follow_the_pad_mode_and_shift_is_the_alt_pad() {
    let pads: [[(usize, u8); 8]; 2] = [
        [(0x03, 0x10), (0x03, 0x20), (0x03, 0x40), (0x03, 0x80), (0x04, 0x01), (0x04, 0x02), (0x04, 0x04), (0x04, 0x08)],
        [(0x07, 0x04), (0x07, 0x08), (0x07, 0x10), (0x07, 0x20), (0x07, 0x40), (0x07, 0x80), (0x08, 0x01), (0x08, 0x02)],
    ];
    let shift = [(0x02, 0x10), (0x06, 0x04)];
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    for (d, deck_pads) in pads.iter().enumerate() {
        let dk = d as u8 + 1;
        for (slot, p) in deck_pads.iter().enumerate() {
            let slot = slot as u8;
            let pad = |a: &[ControlAction], on: bool| {
                matches!(a, [ControlAction::Deck { deck, action: DeckAction::Pad { index, pressed, .. } }]
                    if *deck == dk && *index == slot && *pressed == on)
            };
            let a = s.handle_hid_report(&buttons(&[*p])).actions;
            assert!(pad(&a, true), "{a:?}");
            let a = s.handle_hid_report(&buttons(&[])).actions;
            assert!(pad(&a, false), "{a:?}");
        }
        // Shift + pad 3 deletes hot cue 3.
        s.handle_hid_report(&buttons(&[shift[d]]));
        let a = s.handle_hid_report(&buttons(&[shift[d], deck_pads[2]])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::PadAlt { index: 2 })], "{a:?}");
        s.handle_hid_report(&buttons(&[shift[d]]));
        s.handle_hid_report(&buttons(&[]));
    }
}

/// REV plays backwards while held (Censor), shift + REV toggles reverse
/// play, FLX toggles slip, KEYLOCK toggles key lock, on both decks.
#[test]
fn reverse_flux_and_key_lock() {
    // (shift, REV, FLX, KEYLOCK) per deck.
    let b = [
        [(0x02, 0x10), (0x02, 0x02), (0x02, 0x01), (0x02, 0x80)],
        [(0x06, 0x04), (0x05, 0x80), (0x05, 0x40), (0x06, 0x20)],
    ];
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    for (d, [shift, rev, flx, kl]) in b.iter().enumerate() {
        let dk = d as u8 + 1;
        let a = s.handle_hid_report(&buttons(&[*rev])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Censor(true))]);
        let a = s.handle_hid_report(&buttons(&[])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Censor(false))]);
        s.handle_hid_report(&buttons(&[*shift]));
        let a = s.handle_hid_report(&buttons(&[*shift, *rev])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Reverse)], "{a:?}");
        s.handle_hid_report(&buttons(&[*shift]));
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[*flx])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::Slip)]);
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
        let a = s.handle_hid_report(&buttons(&[*kl])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::KeyLock)]);
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    }
}

/// SHIFT + KEYLOCK toggles key sync; KEYLOCK alone still toggles key lock,
/// on both decks.
#[test]
fn shift_and_key_lock_is_key_sync() {
    // (shift, KEYLOCK) per deck.
    let b = [[(0x02, 0x10), (0x02, 0x80)], [(0x06, 0x04), (0x06, 0x20)]];
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    for (d, [shift, kl]) in b.iter().enumerate() {
        let dk = d as u8 + 1;
        let a = s.handle_hid_report(&buttons(&[*kl])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::KeyLock)]);
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
        s.handle_hid_report(&buttons(&[*shift]));
        let a = s.handle_hid_report(&buttons(&[*shift, *kl])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::KeySync)], "{a:?}");
        s.handle_hid_report(&buttons(&[*shift]));
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[*kl])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::KeyLock)]);
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    }
}

/// The HOTCUE, STEM and FLUX LOOP buttons set the deck's pad mode; PATTERN
/// is the Pattern Player step editor.
#[test]
fn pad_mode_buttons() {
    // (hotcue, stem, pattern, flux loop) per deck.
    let b = [
        [(0x03, 0x01), (0x03, 0x02), (0x03, 0x04), (0x03, 0x08)],
        [(0x06, 0x40), (0x06, 0x80), (0x07, 0x01), (0x07, 0x02)],
    ];
    let mut s = mx2();
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
    for (d, [hot, stem, pattern, flux]) in b.iter().enumerate() {
        let dk = d as u8 + 1;
        let a = s.handle_hid_report(&buttons(&[*flux])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::PadMode(PadMode::LoopRoll))]);
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[*hot])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::PadMode(PadMode::HotCue))]);
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[*stem])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::PadMode(PadMode::Stems))]);
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[*pattern])).actions;
        assert_eq!(
            a,
            vec![ControlAction::PatternPlayer {
                unit: dk,
                action: od_controller::PatternPlayerAction::Button { shift: false },
            }]
        );
        s.handle_hid_report(&buttons(&[]));
        let shift = if d == 0 { (0x02, 0x10) } else { (0x06, 0x04) };
        s.handle_hid_report(&buttons(&[shift]));
        let a = s.handle_hid_report(&buttons(&[shift, *pattern])).actions;
        assert_eq!(
            a,
            vec![ControlAction::PatternPlayer {
                unit: dk,
                action: od_controller::PatternPlayerAction::Button { shift: true },
            }]
        );
        s.handle_hid_report(&buttons(&[shift]));
        s.handle_hid_report(&buttons(&[]));
    }
}

/// The master knob (report 0x02, word at 0x25) is the master level: fully
/// open is 1.0 (unity), as on the other mappings.
#[test]
fn master_knob_is_the_master_level() {
    let level = |a: &[ControlAction]| {
        a.iter().find_map(|x| match x {
            ControlAction::MasterLevel(v) => Some(*v),
            _ => None,
        })
    };
    let mut s = mx2();
    let a = s.handle_hid_report(&knobs(&[(0x25, 0x0000)])).actions;
    assert_eq!(level(&a), Some(0.0), "{a:?}");
    let a = s.handle_hid_report(&knobs(&[(0x25, 0x0FFF)])).actions;
    assert_eq!(level(&a), Some(1.0), "{a:?}");
}

/// The tempo faders read the other way round from the unit's values: the
/// lowest value is the fastest tempo. The channel faders do not.
#[test]
fn tempo_faders_are_inverted() {
    let tempo = |a: &[ControlAction], d: u8| {
        a.iter().find_map(|x| match x {
            ControlAction::Deck {
                deck,
                action: DeckAction::Tempo(v),
            } if *deck == d => Some(*v),
            _ => None,
        })
    };
    let mut s = mx2();
    let a = s
        .handle_hid_report(&knobs(&[(0x31, 0x0000), (0x33, 0x0FFF), (0x2B, 0x0FFF)]))
        .actions;
    assert_eq!(tempo(&a, 1), Some(1.0), "{a:?}");
    assert_eq!(tempo(&a, 2), Some(-1.0), "{a:?}");
    assert!(a.contains(&ControlAction::Mixer {
        channel: 1,
        action: MixerAction::Fader(1.0)
    }));
    let a = s
        .handle_hid_report(&knobs(&[(0x31, 0x0FFF), (0x33, 0x0000), (0x2B, 0x0FFF)]))
        .actions;
    assert_eq!(tempo(&a, 1), Some(-1.0), "{a:?}");
    assert_eq!(tempo(&a, 2), Some(1.0), "{a:?}");
}

#[test]
fn platters_turn_and_search_with_shift() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&platters(100, 0)).actions.is_empty());
    // 1024 counts per turn arrive as the controller layer's 720.
    let a = s.handle_hid_report(&platters(100 + 1024, 0)).actions;
    assert_eq!(
        a,
        vec![deck(
            1,
            DeckAction::JogTurn {
                ticks: 720,
                mode: JogMode::Scratch
            }
        )]
    );
    // Backwards across the wrap of the counter.
    let mut s = mx2();
    s.handle_hid_report(&platters(0, 2));
    let a = s
        .handle_hid_report(&platters(0, 2u32.wrapping_sub(1024)))
        .actions;
    assert_eq!(
        a,
        vec![deck(
            2,
            DeckAction::JogTurn {
                ticks: -720,
                mode: JogMode::Scratch
            }
        )]
    );
    // SHIFT on deck 1 held: its platter searches.
    s.handle_hid_report(&buttons(&[]));
    let a = s.handle_hid_report(&buttons(&[(0x02, 0x10)])).actions;
    assert_eq!(a, vec![deck(1, DeckAction::Shift(true))]);
    s.handle_hid_report(&platters(0, 2u32.wrapping_sub(1024)));
    let a = s
        .handle_hid_report(&platters(1024, 2u32.wrapping_sub(1024)))
        .actions;
    assert!(
        matches!(
            a[..],
            [ControlAction::Deck {
                deck: 1,
                action: DeckAction::JogTurn {
                    mode: JogMode::Search,
                    ..
                }
            }]
        ),
        "{a:?}"
    );
}

#[test]
fn browse_encoder_counts_in_its_nibble() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[(0x0C, 0x0F)]));
    // 15 → 0 is one step forward; the other nibble (deck 2) did not move.
    let a = s.handle_hid_report(&buttons(&[])).actions;
    assert!(
        matches!(
            a[..],
            [ControlAction::Browse(BrowseAction::Rotate { delta: 1, .. })]
        ),
        "{a:?}"
    );
    let a = s.handle_hid_report(&buttons(&[(0x0D, 0xF0)])).actions;
    assert!(
        matches!(
            a[..],
            [ControlAction::Browse(BrowseAction::Rotate {
                delta: -1,
                ..
            })]
        ),
        "{a:?}"
    );
}

#[test]
fn reports_of_other_ids_or_too_short_send_nothing() {
    let mut s = mx2();
    assert!(s.handle_hid_report(&[]).actions.is_empty());
    assert!(s.handle_hid_report(&[0x7F, 1, 2, 3]).actions.is_empty());
    s.handle_hid_report(&buttons(&[]));
    // Byte 0x0A holds the browse presses and the loop encoder pushes; its
    // spare bits are unmapped.
    let mut r = buttons(&[]);
    r[0x0A] = 0x40;
    assert!(s.handle_hid_report(&r).actions.is_empty());
}

#[test]
fn bad_hid_entries_are_rejected() {
    let base = "schema = 1\n[device]\nid = \"x\"\nname = \"x\"\nvendor = \"x\"\nmodel = \"x\"\ndecks = 2\n\
                [device.match]\nport_names = []\nusb_vendor_id = 1\nusb_product_id = 2\n";
    for (entry, why) in [
        (
            "report = 1\nbyte = 1\nmask = 0x05\naction = \"deck.play_pause\"\ndeck = 1",
            "mask with a gap",
        ),
        (
            "report = 1\nbyte = 0\naction = \"deck.play_pause\"\ndeck = 1",
            "byte 0 is the report ID",
        ),
        (
            "report = 1\nbyte = 1\nsize = 3\naction = \"crossfader\"",
            "size 3",
        ),
        (
            "report = 1\nbyte = 1\naction = \"deck.play_pause\"",
            "deck action without deck",
        ),
        (
            "report = 2\nbyte = 1\nsize = 2\nrange = 0x10000\naction = \"crossfader\"",
            "range beyond the mask",
        ),
        (
            "report = 2\nbyte = 1\nsize = 2\nmode = \"absolute14\"\naction = \"crossfader\"",
            "absolute14",
        ),
    ] {
        let toml = format!("{base}[[hid_input]]\n{entry}\n");
        assert!(Mapping::from_toml_str(&toml).is_err(), "{why}");
    }
}

/// TT sets vinyl mode and JOG CD mode, on each deck.
#[test]
fn tt_and_jog_set_the_jog_mode() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    for (dk, tt, jog) in [(1u8, (0x02, 0x04), (0x02, 0x08)), (2, (0x06, 0x01), (0x06, 0x02))] {
        let a = s.handle_hid_report(&buttons(&[tt])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::SetVinylMode(true))]);
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[jog])).actions;
        assert_eq!(a, vec![deck(dk, DeckAction::SetVinylMode(false))]);
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "release");
    }
}

/// The FX keys under the TRIMs: unit 1 / 2 on that channel (a toggle).
#[test]
fn fx_keys_under_the_trims_toggle_the_unit_on_the_channel() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    for (ch, fx1, fx2) in [(1u8, (0x08, 0x10), (0x08, 0x20)), (2, (0x09, 0x01), (0x09, 0x02))] {
        for (unit, key) in [(1u8, fx1), (2, fx2)] {
            let a = s.handle_hid_report(&buttons(&[key])).actions;
            assert_eq!(
                a,
                vec![ControlAction::TempoFx {
                    unit,
                    action: TempoFxAction::AssignToggle(ch),
                }],
                "channel {ch} FX {unit}"
            );
            assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "release");
        }
    }
}

/// FX under each filter knob toggles that channel's Channel FX.
#[test]
fn filter_fx_keys_toggle_channel_fx() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    for (ch, key) in [(1u8, (0x08, 0x40)), (2, (0x09, 0x04))] {
        let a = s.handle_hid_report(&buttons(&[key])).actions;
        assert_eq!(
            a,
            vec![ControlAction::Mixer {
                channel: ch,
                action: MixerAction::ChannelFxToggle,
            }],
            "channel {ch}"
        );
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "release");
    }
}

/// The microphone key under FILTER toggles the bar's MIC.
#[test]
fn microphone_key_toggles_mic() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    let a = s.handle_hid_report(&buttons(&[(0x0A, 0x02)])).actions;
    assert_eq!(a, vec![ControlAction::MicToggle]);
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "release");
}

/// FILTER toggles filter mode; Channel FX 1-4 pick a slot.
#[test]
fn filter_and_channel_fx_slots() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    let a = s.handle_hid_report(&buttons(&[(0x0A, 0x01)])).actions;
    assert_eq!(a, vec![ControlAction::ChannelFx(ChannelFxAction::FilterToggle)]);
    assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "FILTER release");
    for (slot, mask) in [(1u8, 0x10), (2, 0x20), (3, 0x40), (4, 0x80)] {
        let a = s.handle_hid_report(&buttons(&[(0x09, mask)])).actions;
        assert_eq!(
            a,
            vec![ControlAction::ChannelFx(ChannelFxAction::Slot(slot))],
            "slot {slot}"
        );
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty(), "release");
    }
}

/// The FX sections: deck 1 drives Tempo FX unit 1, deck 2 unit 2.
#[test]
fn fx_sections_drive_their_tempo_fx_unit() {
    let mut s = mx2();
    s.handle_hid_report(&buttons(&[]));
    s.handle_hid_report(&knobs(&[]));
    let fx = |unit, action| ControlAction::TempoFx { unit, action };
    for (unit, b, level, param, shift) in [
        (1u8, [(0x01, 0x01), (0x01, 0x02), (0x01, 0x04), (0x01, 0x08)], 0x01, 0x03, (0x02, 0x10)),
        (2, [(0x04, 0x40), (0x04, 0x80), (0x05, 0x01), (0x05, 0x02)], 0x09, 0x0B, (0x06, 0x04)),
    ] {
        let press = |s: &mut ControllerSession, held: &[(usize, u8)]| {
            let a = s.handle_hid_report(&buttons(held)).actions;
            s.handle_hid_report(&buttons(&[]));
            a
        };
        assert_eq!(press(&mut s, &[b[0]]), vec![fx(unit, TempoFxAction::Toggle)], "ON");
        assert_eq!(press(&mut s, &[b[1]]), vec![fx(unit, TempoFxAction::BeatDown)]);
        assert_eq!(press(&mut s, &[b[2]]), vec![fx(unit, TempoFxAction::BeatUp)]);
        // Echo Out while held.
        assert_eq!(
            s.handle_hid_report(&buttons(&[b[3]])).actions,
            vec![fx(
                unit,
                TempoFxAction::Release {
                    kind: ReleaseFxKind::EchoOut,
                    on: true,
                }
            )]
        );
        assert_eq!(
            s.handle_hid_report(&buttons(&[])).actions,
            vec![fx(
                unit,
                TempoFxAction::Release {
                    kind: ReleaseFxKind::EchoOut,
                    on: false,
                }
            )]
        );
        // Shift + 2 / 3: previous / next effect.
        s.handle_hid_report(&buttons(&[shift]));
        let a = s.handle_hid_report(&buttons(&[shift, b[1]])).actions;
        assert_eq!(a, vec![fx(unit, TempoFxAction::SelectPrev)], "shift + 2");
        s.handle_hid_report(&buttons(&[shift]));
        let a = s.handle_hid_report(&buttons(&[shift, b[2]])).actions;
        assert_eq!(a, vec![fx(unit, TempoFxAction::SelectNext)], "shift + 3");
        s.handle_hid_report(&buttons(&[]));
        // Knob 1 dry/wet 0..1, knob 2 PARAM -1..1 (here both at the top).
        let a = s.handle_hid_report(&knobs(&[(level, 0x0FFF), (param, 0x0FFF)])).actions;
        assert!(a.contains(&fx(unit, TempoFxAction::Level(1.0))), "{a:?}");
        assert!(a.contains(&fx(unit, TempoFxAction::Param(1.0))), "{a:?}");
        // SHIFT+ON cycles to Pattern Player.
        s.handle_hid_report(&buttons(&[shift]));
        let a = s.handle_hid_report(&buttons(&[shift, b[0]])).actions;
        assert_eq!(
            a,
            vec![ControlAction::PatternPlayer {
                unit,
                action: od_controller::PatternPlayerAction::CycleMode,
            }],
            "shift + ON"
        );
        s.handle_hid_report(&buttons(&[shift]));
        s.handle_hid_report(&buttons(&[]));
    }
}

/// FX knobs 3 and 4 (Mixxx offsets, unverified on the unit).
#[test]
fn fx_knobs_three_and_four() {
    let mut s = mx2();
    s.handle_hid_report(&knobs(&[]));
    let a = s.handle_hid_report(&knobs(&[(0x05, 0x0FFF), (0x07, 0x0FFF)])).actions;
    assert!(
        a.contains(&ControlAction::PatternPlayer {
            unit: 1,
            action: od_controller::PatternPlayerAction::Pitch(1.0),
        }),
        "{a:?}"
    );
    assert!(
        a.contains(&ControlAction::PatternPlayer {
            unit: 1,
            action: od_controller::PatternPlayerAction::Decay(1.0),
        }),
        "{a:?}"
    );
    let a = s.handle_hid_report(&knobs(&[(0x0D, 0x0FFF), (0x0F, 0x0FFF)])).actions;
    assert!(
        a.iter().any(|x| matches!(
            x,
            ControlAction::PatternPlayer {
                unit: 2,
                action: od_controller::PatternPlayerAction::Pitch(1.0),
            }
        )),
        "{a:?}"
    );
}

/// The keys around the browser encoder: VIEW enlarges the browser and
/// PREVIEW plays the selection in the preview deck, on both channels.
#[test]
fn browser_view_and_preview_keys() {
    for (byte, mask) in [(0x01, 0x80), (0x05, 0x20)] {
        let mut s = mx2();
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[(byte, mask)])).actions;
        assert!(
            matches!(a[..], [ControlAction::Browse(BrowseAction::ViewToggle)]),
            "byte 0x{byte:02X} mask 0x{mask:02X}: {a:?}"
        );
    }
    for (byte, mask) in [(0x01, 0x40), (0x05, 0x10)] {
        let mut s = mx2();
        s.handle_hid_report(&buttons(&[]));
        let a = s.handle_hid_report(&buttons(&[(byte, mask)])).actions;
        assert!(
            matches!(a[..], [ControlAction::Browse(BrowseAction::Preview)]),
            "byte 0x{byte:02X} mask 0x{mask:02X}: {a:?}"
        );
    }
}

/// SHIFT + PLAY on the MX2 is brake on that deck's Tempo FX unit while
/// held; letting SHIFT go before PLAY still releases the brake, and
/// play/pause does not fire.
#[test]
fn shift_play_brakes_and_releases_even_if_shift_goes_first() {
    let brake = |unit, on| {
        ControlAction::TempoFx {
            unit,
            action: TempoFxAction::Release {
                kind: ReleaseFxKind::Brake,
                on,
            },
        }
    };
    for (dk, shift, play) in [(1u8, (0x02, 0x10), (0x04, 0x20)), (2, (0x06, 0x04), (0x08, 0x08))] {
        let mut s = mx2();
        s.handle_hid_report(&buttons(&[]));
        // PLAY alone: play/pause, release silent.
        assert_eq!(
            s.handle_hid_report(&buttons(&[play])).actions,
            vec![deck(dk, DeckAction::PlayPause)]
        );
        assert!(s.handle_hid_report(&buttons(&[])).actions.is_empty());
        // SHIFT + PLAY alone (without shift) still play/pause.
        s.handle_hid_report(&buttons(&[shift]));
        assert_eq!(
            s.handle_hid_report(&buttons(&[shift, play])).actions,
            vec![brake(dk, true)],
            "deck {dk}: shift + play"
        );
        // SHIFT up first, then PLAY up: the brake is released.
        // SHIFT itself reports Shift(false); play/pause does not fire.
        let up = s.handle_hid_report(&buttons(&[play])).actions;
        assert!(
            up.iter().all(|a| matches!(
                a,
                ControlAction::Deck {
                    action: DeckAction::Shift(false),
                    ..
                }
            )),
            "deck {dk}: shift up while play held: {up:?}"
        );
        assert_eq!(
            s.handle_hid_report(&buttons(&[])).actions,
            vec![brake(dk, false)],
            "deck {dk}: brake released"
        );
        // PLAY up before SHIFT.
        s.handle_hid_report(&buttons(&[shift]));
        assert_eq!(
            s.handle_hid_report(&buttons(&[shift, play])).actions,
            vec![brake(dk, true)]
        );
        assert_eq!(
            s.handle_hid_report(&buttons(&[shift])).actions,
            vec![brake(dk, false)]
        );
        s.handle_hid_report(&buttons(&[]));
        // PLAY held, then SHIFT: no brake, and releasing PLAY is silent.
        s.handle_hid_report(&buttons(&[play]));
        let shifted = s.handle_hid_report(&buttons(&[play, shift])).actions;
        assert!(
            shifted.iter().all(|a| matches!(
                a,
                ControlAction::Deck {
                    action: DeckAction::Shift(true),
                    ..
                }
            )),
            "deck {dk}: shift while play held: {shifted:?}"
        );
        assert!(s.handle_hid_report(&buttons(&[shift])).actions.is_empty());
        s.handle_hid_report(&buttons(&[]));
    }
}
