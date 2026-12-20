//! Offline-render tests for the two Pattern Players.

mod common;

use std::sync::Arc;

use common::*;
use od_engine::*;

fn dc(frames: usize, v: f32) -> Arc<SampleData> {
    SampleData::new(
        od_decode::DecodedAudio {
            sample_rate: SR,
            channels: 2,
            samples: vec![v; frames * 2],
        },
        SR,
    )
}

fn clock_rig() -> Rig {
    let mut rig = Rig::new(2);
    let n = 60 * SR as usize;
    rig.deck(
        0,
        DeckCommand::Load(track_from(1, vec![0.0; n * 2], 120.0, 0.0)),
    );
    rig.deck(0, DeckCommand::Play);
    rig
}

fn onsets(out: &[f32], thresh: f32) -> Vec<usize> {
    let mut v = Vec::new();
    let mut prev = 0.0f32;
    for (i, f) in out.chunks_exact(2).enumerate() {
        if prev.abs() <= thresh && f[0].abs() > thresh {
            v.push(i);
        }
        prev = f[0];
    }
    v
}

fn load(rig: &mut Rig, player: usize, sample: usize, amp: f32) {
    rig.send(Command::Pattern(
        player,
        PatternCommand::Load {
            sample,
            data: dc(2_000, amp),
        },
    ));
}

#[test]
fn two_players_keep_their_own_groove() {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.4);
    load(&mut rig, 1, 0, 0.15);
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 0,
            steps: [0x0001, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(
        1,
        PatternCommand::StoreGroove {
            groove: 0,
            steps: [0x0010, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(0, PatternCommand::PlayFrom(Some(1.0))));
    rig.send(Command::Pattern(1, PatternCommand::PlayFrom(Some(1.0))));
    // One bar at 120 BPM: 2 s = 96 000 frames. Start on beat 1 = 24 000.
    let out = rig.render(96_000 / BLOCK);
    let hits_a = onsets(&out, 0.3);
    let hits_b = onsets(&out, 0.1);
    assert!(
        hits_a.iter().any(|&f| (f as i32 - 24_000).abs() < 8),
        "player 0 hits step 1 on beat 1: {hits_a:?}"
    );
    // Player 1 step 5 is one beat later: 48 000.
    assert!(
        hits_b.iter().any(|&f| (f as i32 - 48_000).abs() < 8),
        "player 1 hits step 5 on beat 2: {hits_b:?}"
    );
    let st = rig.state();
    assert!(st.pattern[0].playing && st.pattern[1].playing);
    assert_eq!(st.pattern[0].steps[0], 0x0001);
    assert_eq!(st.pattern[1].steps[0], 0x0010);
}

#[test]
fn play_starts_on_the_next_beat() {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.5);
    rig.send(Command::Pattern(
        0,
        PatternCommand::SetSteps {
            sample: 0,
            mask: 0x0001,
        },
    ));
    // 30 080 frames in: beat ≈ 1.253. Next beat is 2.0 = 48 000.
    rig.render(235);
    rig.send(Command::Pattern(0, PatternCommand::Play(true)));
    let out = rig.render(200);
    let hits = onsets(&out, 1e-3);
    // 235 * 128 = 30 080; next beat 48 000; offset in this render:
    // Play is applied at the start of the next block, so the wait is
    // 48 000 - 30 080 - 128 = 17 792 from the first sample of `out`.
    assert!(!hits.is_empty(), "the kick sounds");
    assert!(
        (hits[0] as i32 - 17_920).abs() < 8,
        "starts on the next beat, got {hits:?}"
    );
    assert!(rig.state().pattern[0].playing);
}

#[test]
fn editing_one_player_leaves_the_other() {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.4);
    load(&mut rig, 1, 0, 0.4);
    rig.send(Command::Pattern(
        0,
        PatternCommand::SetSteps {
            sample: 0,
            mask: 0xFFFF,
        },
    ));
    rig.send(Command::Pattern(
        1,
        PatternCommand::SetSteps {
            sample: 0,
            mask: 0x0001,
        },
    ));
    rig.send(Command::Pattern(0, PatternCommand::SelectSample(0)));
    rig.send(Command::Pattern(0, PatternCommand::ToggleStep { step: 0 }));
    rig.render(1);
    let st = rig.state();
    assert_eq!(st.pattern[0].steps[0], 0xFFFE);
    assert_eq!(st.pattern[1].steps[0], 0x0001);
}

#[test]
fn groove_change_waits_for_the_bar_and_stays_on_its_player() {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.5);
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 0,
            steps: [0x0001, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 1,
            steps: [0x0010, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(1, PatternCommand::SetGroove(1)));
    rig.send(Command::Pattern(0, PatternCommand::PlayFrom(Some(0.0))));
    rig.render(10);
    rig.send(Command::Pattern(0, PatternCommand::SetGroove(1)));
    rig.render(1);
    let st = rig.state();
    assert_eq!(st.pattern[0].groove, 0);
    assert_eq!(st.pattern[0].pending_groove, Some(1));
    assert_eq!(st.pattern[1].groove, 1);
    // Next bar is beat 4 = 96 000 frames. A few blocks past that.
    rig.render(96_000 / BLOCK + 4);
    let st = rig.state();
    assert_eq!(st.pattern[0].groove, 1);
    assert_eq!(st.pattern[0].pending_groove, None);
    assert_eq!(st.pattern[0].steps[0], 0x0010);
}

fn steps_seen(rig: &mut Rig, blocks: usize) -> u16 {
    let mut mask = 0u16;
    for _ in 0..blocks {
        rig.render(1);
        mask |= 1 << rig.state().pattern[0].step;
    }
    mask
}

fn playing_pattern() -> Rig {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.5);
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 0,
            steps: [0xFFFF, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(0, PatternCommand::PlayFrom(Some(0.0))));
    rig.render(4);
    rig
}

#[test]
fn master_loop_does_not_shorten_the_pattern() {
    let mut rig = playing_pattern();
    rig.deck(0, DeckCommand::AutoLoop { beats: 2.0 });
    // Two bars of wall time: a 2-beat loop wraps twice, the pattern must
    // still visit every step.
    let mask = steps_seen(&mut rig, 192_000 / BLOCK);
    assert_eq!(mask, 0xFFFF, "2-beat master loop kept steps {mask:#06x}");
}

#[test]
fn master_cue_jump_does_not_rewind_the_pattern() {
    let mut rig = playing_pattern();
    // Into the second half of the bar, then jump the master back to the start.
    rig.render(60_000 / BLOCK);
    let before = rig.state().pattern[0].step;
    assert!(before >= 8, "pattern should be past step 8, got {before}");
    rig.deck(0, DeckCommand::Seek { seconds: 0.0 });
    rig.render(2);
    let after = rig.state().pattern[0].step;
    assert!(
        after >= before,
        "cue jump rewound the pattern from {before} to {after}"
    );
    let mask = steps_seen(&mut rig, 96_000 / BLOCK);
    assert_eq!(mask, 0xFFFF, "after the jump steps were {mask:#06x}");
}

#[test]
fn groove_change_still_waits_for_the_bar_during_a_master_loop() {
    let mut rig = clock_rig();
    load(&mut rig, 0, 0, 0.5);
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 0,
            steps: [0x0001, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(
        0,
        PatternCommand::StoreGroove {
            groove: 1,
            steps: [0x0010, 0, 0, 0, 0, 0, 0, 0],
            swing: 0.0,
            half_time: false,
        },
    ));
    rig.send(Command::Pattern(0, PatternCommand::PlayFrom(Some(0.0))));
    rig.render(10);
    rig.deck(0, DeckCommand::AutoLoop { beats: 2.0 });
    rig.send(Command::Pattern(0, PatternCommand::SetGroove(1)));
    rig.render(1);
    assert_eq!(rig.state().pattern[0].groove, 0);
    assert_eq!(rig.state().pattern[0].pending_groove, Some(1));
    // Next bar of the continuous clock is beat 4 = 96 000 frames.
    rig.render(96_000 / BLOCK + 4);
    let st = rig.state();
    assert_eq!(st.pattern[0].groove, 1);
    assert_eq!(st.pattern[0].pending_groove, None);
}
