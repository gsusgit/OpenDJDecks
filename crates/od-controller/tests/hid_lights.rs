//! HID lights (`[[hid_output]]`): the MX2's output report 0x80 as the
//! session builds it from the application's feedback. No device involved.

use od_controller::action::PadMode;
use od_controller::feedback::{ControlFeedback, DeckElement, FeedbackTarget, LedState, MixerElement};
use od_controller::mapping::Mapping;
use od_controller::session::ControllerSession;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn mx2() -> ControllerSession {
    let p = od_controller::bundled_mappings_dir().join("controllers/mx2.toml");
    ControllerSession::new(Arc::new(
        Mapping::load(&p).unwrap_or_else(|e| panic!("mx2: {e}")),
    ))
}

fn buttons(set: &[(usize, u8)]) -> Vec<u8> {
    let mut r = vec![0u8; 15];
    r[0] = 0x01;
    for (i, b) in set {
        r[*i] |= b;
    }
    r
}

fn ms(t: Instant, n: u64) -> Instant {
    t + Duration::from_millis(n)
}

/// (deck 1 offset, deck 2 offset, dim, full) of the transport lights.
const LIGHTS: [(usize, usize, u8, u8); 21] = [
    (0x0D, 0x2B, 0x48, 0x4A), // SHIFT, white
    (0x0E, 0x2C, 0x2C, 0x2E), // SYNC, blue
    (0x0F, 0x2D, 0x2C, 0x2E), // MASTER, blue
    (0x10, 0x2E, 0x2C, 0x2E), // KEYLOCK, blue
    (0x1D, 0x3B, 0x2C, 0x2E), // CUE, blue
    (0x1E, 0x3C, 0x1C, 0x1E), // PLAY, green
    (0x40, 0x44, 0x48, 0x4A), // headphone cue, white
    (0x3F, 0x43, 0x14, 0x16), // filter FX, yellow dim / full
    (0x09, 0x27, 0x04, 0x06), // FLX, red
    (0x0A, 0x28, 0x04, 0x06), // REV, red
    (0x11, 0x2F, 0x2C, 0x2E), // HOTCUE mode, blue
    (0x12, 0x30, 0x2C, 0x2E), // STEM mode, blue
    (0x13, 0x31, 0x2C, 0x2E), // PATTERN mode, blue
    (0x14, 0x32, 0x2C, 0x2E), // FLUX LOOP mode, blue
    (0x0B, 0x29, 0x2C, 0x2E), // TT (vinyl), blue
    (0x3D, 0x41, 0x0C, 0x0E), // FX 1 assign (channel 1 / 2), orange
    (0x3E, 0x42, 0x0C, 0x0E), // FX 2 assign (channel 1 / 2), orange
    (0x01, 0x1F, 0x0C, 0x0E), // FX ON (unit 1 / 2), orange
    (0x04, 0x22, 0x0C, 0x0E), // FX Echo Out (unit 1 / 2), orange
    (0x07, 0x25, 0x2C, 0x2E), // PREVIEW (browser), blue
    (0x08, 0x26, 0x2C, 0x2E), // VIEW (maximize library), blue
];

/// FILTER and Channel FX 1-4: (offset, dim). Full colours are in the mapping.
const CHANNEL_FX_LIGHTS: [(usize, u8); 5] = [
    (0x49, 0x0C), // FILTER, orange
    (0x45, 0x04), // 1, red
    (0x46, 0x20), // 2, Mixxx green
    (0x47, 0x2C), // 3, blue
    (0x48, 0x14), // 4, yellow
];

#[test]
fn first_report_is_whole_and_every_light_dim() {
    let mut s = mx2();
    let t = Instant::now();
    let out = s.poll_hid_output(t);
    assert_eq!(out.len(), 1, "one report");
    let r = &out[0];
    assert_eq!(r.len(), 106, "report ID and 105 bytes");
    assert_eq!(r[0], 0x80);
    for (d1, d2, dim, _) in LIGHTS {
        assert_eq!(r[d1], dim, "deck 1 offset 0x{d1:02X}");
        assert_eq!(r[d2], dim, "deck 2 offset 0x{d2:02X}");
    }
    // JOG shows CD mode: lit while the vinyl state is off (here: unknown).
    assert_eq!((r[0x0C], r[0x2A]), (0x2E, 0x2E), "JOG full");
    for (offset, dim) in CHANNEL_FX_LIGHTS {
        assert_eq!(r[offset], dim, "Channel FX offset 0x{offset:02X}");
    }
    assert_eq!(r[0x4A], 0x48, "microphone key dim");
    let mut lit = LIGHTS.iter().flat_map(|l| [l.0, l.1]).collect::<Vec<_>>();
    lit.extend([0x0C, 0x2A, 0x4A]);
    lit.extend(CHANNEL_FX_LIGHTS.iter().map(|l| l.0));
    for (i, b) in r.iter().enumerate().skip(1) {
        if !lit.contains(&i) {
            assert_eq!(*b, 0, "unmapped byte 0x{i:02X} stays off");
        }
    }
    assert!(s.poll_hid_output(ms(t, 100)).is_empty(), "nothing changed");
}

#[test]
fn feedback_lights_full_and_is_rate_limited() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Play, true));
    assert!(s.poll_hid_output(ms(t, 5)).is_empty(), "within 20 ms: waits");
    let out = s.poll_hid_output(ms(t, 20));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0][0x1E], 0x1E, "deck 1 PLAY full green");
    assert_eq!(out[0][0x3C], 0x1C, "deck 2 PLAY still dim");
    s.feedback(&ControlFeedback::deck_led(2, DeckElement::Sync, true));
    s.feedback(&ControlFeedback::deck_led(2, DeckElement::Master, true));
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::KeyLock, true));
    s.feedback(&ControlFeedback::led(
        FeedbackTarget::Mixer {
            channel: 2,
            element: MixerElement::Cue,
        },
        true,
    ));
    let out = s.poll_hid_output(ms(t, 45));
    assert_eq!(out.len(), 1, "several changes, one report");
    let r = &out[0];
    assert_eq!((r[0x2C], r[0x2D], r[0x10], r[0x44]), (0x2E, 0x2E, 0x2E, 0x4A));
    assert_eq!((r[0x3F], r[0x43]), (0x14, 0x14), "filter FX still dim");
    // The same values again: nothing to write.
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Play, true));
    assert!(s.poll_hid_output(ms(t, 100)).is_empty());
}

#[test]
fn cue_blinks_between_dim_and_full() {
    let mut s = mx2();
    let t = Instant::now();
    s.feedback(&ControlFeedback::led_state(
        FeedbackTarget::Deck {
            deck: 1,
            element: DeckElement::Cue,
        },
        LedState::Blink,
    ));
    // The mapping's blink period is the default 500 ms.
    let mut seen = Vec::new();
    for n in [0u64, 250, 600, 1100] {
        for r in s.poll_hid_output(ms(t, n)) {
            seen.push(r[0x1D]);
        }
    }
    assert!(seen.contains(&0x2E) && seen.contains(&0x2C), "{seen:x?}");
}

#[test]
fn shift_lights_while_held_without_the_app() {
    let mut s = mx2();
    let t = Instant::now();
    s.handle_hid_report(&buttons(&[]));
    s.poll_hid_output(t);
    s.handle_hid_report(&buttons(&[(0x06, 0x04)]));
    let r = s.poll_hid_output(ms(t, 30));
    assert_eq!(r[0][0x2B], 0x4A, "deck 2 SHIFT full white while held");
    assert_eq!(r[0][0x0D], 0x48, "deck 1 SHIFT dim");
    s.handle_hid_report(&buttons(&[]));
    let r = s.poll_hid_output(ms(t, 60));
    assert_eq!(r[0][0x2B], 0x48, "dim again on release");
}

#[test]
fn letting_go_turns_every_light_off_and_all_off_dims() {
    let mut s = mx2();
    let off = s.hid_all_off();
    assert_eq!(off.len(), 1);
    assert_eq!(off[0][0], 0x80);
    assert_eq!(off[0].len(), 106);
    assert!(off[0][1..].iter().all(|b| *b == 0));
    // AllOff from the app shows the off (dim) values, not dark.
    let t = Instant::now();
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Play, true));
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::AllOff);
    let r = s.poll_hid_output(ms(t, 30));
    assert_eq!(r[0][0x1E], 0x1C);
}

#[test]
fn hid_output_entries_are_checked() {
    let base = r#"
schema = 1
[device]
id = "t"
name = "T"
vendor = "V"
model = "M"
decks = 2
[device.match]
port_names = []
usb_vendor_id = 1
usb_product_id = 2
[[hid_input]]
report = 1
byte = 1
mask = 1
deck = 1
action = "deck.play_pause"
"#;
    let ok = format!(
        "{base}[[hid_output_report]]\nreport = 0x80\nsize = 4\n[[hid_output]]\nreport = 0x80\noffset = 3\ndeck = 1\ntarget = \"deck.play\"\n"
    );
    let m = Mapping::from_toml_str(&ok).unwrap();
    assert_eq!(m.hid_outputs.len(), 1);
    assert_eq!(m.hid_output_reports, vec![(0x80, 4)]);
    let outside = ok.replace("offset = 3", "offset = 4");
    assert!(Mapping::from_toml_str(&outside).is_err(), "offset past the report");
    let id_byte = ok.replace("offset = 3", "offset = 0");
    assert!(Mapping::from_toml_str(&id_byte).is_err(), "offset 0 is the report ID");
    let undeclared = ok.replace("report = 0x80\noffset", "report = 0x81\noffset");
    assert!(Mapping::from_toml_str(&undeclared).is_err(), "report not declared");
    let no_deck = ok.replace("deck = 1\ntarget", "target");
    assert!(Mapping::from_toml_str(&no_deck).is_err(), "deck target without deck");
}

#[test]
fn rev_shows_censor_or_reverse_and_flx_slip() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Censor, true));
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Reverse, false));
    s.feedback(&ControlFeedback::deck_led(2, DeckElement::Slip, true));
    let r = s.poll_hid_output(ms(t, 30));
    assert_eq!(r[0][0x0A], 0x06, "deck 1 REV full while censor is held");
    assert_eq!(r[0][0x27], 0x06, "deck 2 FLX full with slip");
    assert_eq!((r[0][0x28], r[0][0x09]), (0x04, 0x04), "the others dim");
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Censor, false));
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Reverse, true));
    assert!(s.poll_hid_output(ms(t, 60)).is_empty(), "reverse on instead: still full");
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Reverse, false));
    let r = s.poll_hid_output(ms(t, 90));
    assert_eq!(r[0][0x0A], 0x04, "neither: dim");
}

#[test]
fn pad_mode_buttons_light_the_deck_mode() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    // As the app sends it: every mode, on for the deck's own.
    let send = |s: &mut ControllerSession, deck: u8, mode: PadMode| {
        for m in PadMode::ALL {
            s.feedback(&ControlFeedback::deck_led(deck, DeckElement::PadMode(m), m == mode));
        }
    };
    send(&mut s, 1, PadMode::HotCue);
    send(&mut s, 2, PadMode::Stems);
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!(&r[0x11..=0x14], &[0x2E, 0x2C, 0x2C, 0x2C], "deck 1 HOTCUE");
    assert_eq!(&r[0x2F..=0x32], &[0x2C, 0x2E, 0x2C, 0x2C], "deck 2 STEM");
    send(&mut s, 1, PadMode::LoopRoll);
    send(&mut s, 2, PadMode::Slicer);
    let r = &s.poll_hid_output(ms(t, 60))[0];
    assert_eq!(&r[0x11..=0x14], &[0x2C, 0x2C, 0x2C, 0x2E], "deck 1 FLUX LOOP (roll)");
    assert_eq!(&r[0x2F..=0x32], &[0x2C; 4], "a mode without a button: all dim");
}

#[test]
fn tt_and_jog_show_the_jog_mode() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::deck_led(1, DeckElement::Vinyl, true));
    s.feedback(&ControlFeedback::deck_led(2, DeckElement::Vinyl, false));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!((r[0x0B], r[0x0C]), (0x2E, 0x2C), "deck 1 vinyl: TT full, JOG dim");
    assert_eq!((r[0x29], r[0x2A]), (0x2C, 0x2E), "deck 2 CD: TT dim, JOG full");
}

#[test]
fn filter_fx_lights_follow_channel_fx() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    let fx = |channel, on| {
        ControlFeedback::led(
            FeedbackTarget::Mixer {
                channel,
                element: MixerElement::ChannelFx,
            },
            on,
        )
    };
    s.feedback(&fx(1, true));
    s.feedback(&fx(2, false));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!((r[0x3F], r[0x43]), (0x16, 0x14), "channel 1 on, channel 2 off");
    s.feedback(&fx(1, false));
    s.feedback(&fx(2, true));
    let r = &s.poll_hid_output(ms(t, 60))[0];
    assert_eq!((r[0x3F], r[0x43]), (0x14, 0x16), "channel 1 off, channel 2 on");
}

#[test]
fn channel_fx_mode_lights_follow_filter_and_slots() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxFilter, true));
    for slot in 1..=4 {
        s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxSlot(slot), false));
    }
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!(r[0x49], 0x0E, "FILTER full in filter mode");
    assert_eq!(&r[0x45..=0x48], &[0x04, 0x20, 0x2C, 0x14], "slots dim");
    s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxFilter, false));
    s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxSlot(2), true));
    let r = &s.poll_hid_output(ms(t, 60))[0];
    assert_eq!(r[0x49], 0x0C, "FILTER dim in effect mode");
    assert_eq!(r[0x46], 0x22, "slot 2 full Mixxx green");
    assert_eq!((r[0x45], r[0x47], r[0x48]), (0x04, 0x2C, 0x14), "the other slots dim");
    s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxSlot(2), false));
    s.feedback(&ControlFeedback::led(FeedbackTarget::ChannelFxSlot(1), true));
    let r = &s.poll_hid_output(ms(t, 90))[0];
    assert_eq!((r[0x45], r[0x46]), (0x06, 0x20), "slot 1 full red");
}

#[test]
fn fx_assign_keys_light_while_their_unit_is_on_the_channel() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    let assigned = |unit, channel, on| {
        ControlFeedback::led(FeedbackTarget::TempoFxAssigned { unit, channel }, on)
    };
    s.feedback(&assigned(1, 2, true));
    s.feedback(&assigned(2, 1, true));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!((r[0x3D], r[0x3E]), (0x0C, 0x0E), "channel 1: FX 2 lit");
    assert_eq!((r[0x41], r[0x42]), (0x0E, 0x0C), "channel 2: FX 1 lit");
}

#[test]
fn fx_on_and_echo_out_light_per_unit() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::led(FeedbackTarget::TempoFxOn { unit: 1 }, true));
    s.feedback(&ControlFeedback::led(FeedbackTarget::TempoFxRelease { unit: 2 }, true));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!((r[0x01], r[0x04]), (0x0E, 0x0C), "unit 1: ON lit");
    assert_eq!((r[0x1F], r[0x22]), (0x0C, 0x0E), "unit 2: Echo Out lit");
}

/// Pads light in the deck's pad mode only; the modes share the pad bytes.
#[test]
fn pads_follow_the_pad_mode() {
    let mut s = mx2();
    let t = Instant::now();
    let first = s.poll_hid_output(t).pop().expect("first report");
    assert_eq!(first[0x15..0x1D].to_vec(), vec![0; 8]);
    let mode = |s: &mut ControllerSession, deck: u8, mode: PadMode| {
        for m in PadMode::ALL {
            s.feedback(&ControlFeedback::deck_led(deck, DeckElement::PadMode(m), m == mode));
        }
    };
    let pad = |s: &mut ControllerSession, deck: u8, mode: PadMode, index: u8, st: LedState| {
        let target = FeedbackTarget::Deck { deck, element: DeckElement::Pad { mode, index } };
        s.feedback(&ControlFeedback::led_state(target, st));
    };
    let pads = |r: &[u8], base: usize| r[base..base + 8].to_vec();
    let mut now = 0;
    let mut poll = |s: &mut ControllerSession| {
        now += 30;
        s.poll_hid_output(ms(t, now)).pop().expect("a report")
    };

    // Before the app said the mode: dark (nothing to write).
    pad(&mut s, 1, PadMode::HotCue, 0, LedState::On);
    assert!(s.poll_hid_output(ms(t, 25)).is_empty());

    // HOT CUE: set blue, empty dim white. Deck 2 has its own mode.
    mode(&mut s, 1, PadMode::HotCue);
    mode(&mut s, 2, PadMode::HotCue);
    pad(&mut s, 2, PadMode::HotCue, 7, LedState::On);
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0x2E, 0x48, 0x48, 0x48, 0x48, 0x48, 0x48, 0x48]);
    assert_eq!(pads(&r, 0x33), vec![0x48, 0x48, 0x48, 0x48, 0x48, 0x48, 0x48, 0x2E]);

    // ROLL: dim green, full while that roll plays; the hot cue is hidden.
    mode(&mut s, 1, PadMode::LoopRoll);
    for i in 0..8 {
        pad(&mut s, 1, PadMode::LoopRoll, i, if i == 2 { LedState::On } else { LedState::Dim });
    }
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0x1C, 0x1C, 0x1E, 0x1C, 0x1C, 0x1C, 0x1C, 0x1C]);
    assert_eq!(r[0x3A], 0x2E, "deck 2 still in HOT CUE");

    // STEMS: vocals heard, inst muted, drums heard, bass muted; drums soloed.
    mode(&mut s, 1, PadMode::Stems);
    for (i, st) in [
        LedState::On,
        LedState::Dim,
        LedState::On,
        LedState::Dim,
        LedState::Dim,
        LedState::Dim,
        LedState::On,
        LedState::Dim,
    ]
    .into_iter()
    .enumerate()
    {
        pad(&mut s, 1, PadMode::Stems, i as u8, st);
    }
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0x1E, 0x04, 0x36, 0x04, 0x1C, 0x2C, 0x36, 0x14]);

    // No stems: dark.
    for i in 0..8 {
        pad(&mut s, 1, PadMode::Stems, i, LedState::Off);
    }
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0; 8]);

    // PATTERN: empty pads dark; a set step dim green, the playhead orange.
    mode(&mut s, 1, PadMode::PatternRecall);
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0; 8]);
    pad(&mut s, 1, PadMode::PatternRecall, 0, LedState::Dim);
    pad(&mut s, 1, PadMode::PatternRecall, 2, LedState::On);
    let r = poll(&mut s);
    assert_eq!(pads(&r, 0x15), vec![0x1C, 0, 0x0E, 0, 0, 0, 0, 0]);
    // Back to HOT CUE: the cue shows again.
    mode(&mut s, 1, PadMode::HotCue);
    let r = poll(&mut s);
    assert_eq!(r[0x15], 0x2E);
}

/// Pattern Player: PATTERN white on steps 9-16, FX ON while the player
/// sounds, assign keys green while the unit is in Pattern Player.
#[test]
fn pattern_player_lights_page_play_and_assign() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    for m in PadMode::ALL {
        s.feedback(&ControlFeedback::deck_led(1, DeckElement::PadMode(m), m == PadMode::PatternRecall));
    }
    s.feedback(&ControlFeedback::led(FeedbackTarget::PatternPage { deck: 1 }, true));
    s.feedback(&ControlFeedback::led(FeedbackTarget::PatternPlaying { unit: 1 }, true));
    s.feedback(&ControlFeedback::led(
        FeedbackTarget::TempoFxAssigned { unit: 1, channel: 1 },
        true,
    ));
    s.feedback(&ControlFeedback::led(
        FeedbackTarget::PatternAssigned { unit: 1, channel: 1 },
        true,
    ));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!(r[0x13], 0x4A, "PATTERN white on page 9-16");
    assert_eq!(r[0x01], 0x0E, "FX ON while the player sounds");
    assert_eq!(r[0x3D], 0x1E, "FX 1 assign green in Pattern Player");
}

/// The browser keys light on both channels: VIEW while the browser is
/// maximized, PREVIEW while the preview deck plays.
#[test]
fn browser_lights_follow_the_browser_and_the_preview() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::led(FeedbackTarget::BrowserExpanded, true));
    s.feedback(&ControlFeedback::led(FeedbackTarget::PreviewPlaying, true));
    let out = s.poll_hid_output(ms(t, 25));
    let r = out.last().expect("a report");
    assert_eq!((r[0x08], r[0x26]), (0x2E, 0x2E), "VIEW full, both channels");
    assert_eq!((r[0x07], r[0x25]), (0x2E, 0x2E), "PREVIEW full, both channels");
    s.feedback(&ControlFeedback::led(FeedbackTarget::BrowserExpanded, false));
    s.feedback(&ControlFeedback::led(FeedbackTarget::PreviewPlaying, false));
    let out = s.poll_hid_output(ms(t, 50));
    let r = out.last().expect("a report");
    assert_eq!((r[0x08], r[0x26]), (0x2C, 0x2C), "VIEW dim again");
    assert_eq!((r[0x07], r[0x25]), (0x2C, 0x2C), "PREVIEW dim again");
}

/// The microphone key is white: dim while MIC is off, full while on.
#[test]
fn microphone_light_follows_mic() {
    let mut s = mx2();
    let t = Instant::now();
    s.poll_hid_output(t);
    s.feedback(&ControlFeedback::led(FeedbackTarget::Mic, true));
    let r = &s.poll_hid_output(ms(t, 30))[0];
    assert_eq!(r[0x4A], 0x4A, "MIC on: full white");
    s.feedback(&ControlFeedback::led(FeedbackTarget::Mic, false));
    let r = &s.poll_hid_output(ms(t, 60))[0];
    assert_eq!(r[0x4A], 0x48, "MIC off: dim white");
}
