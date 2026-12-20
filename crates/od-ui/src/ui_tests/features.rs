//! Behaviour tests for features of `tests/parity/features.toml`: each drives
//! the real window (clicks, drags, wheel, keys) and asserts the resulting
//! library, engine or view state.

use super::flows::{deck_title, deck_views};
use super::harness::*;
use slint::platform::Key;
use slint::{ComponentHandle, Model};

fn perform(ui: &Ui) {
    ui.app.ui.invoke_set_mode("perform".into());
    ui.pump(300);
}

fn row(ui: &Ui, title: &str) -> i_slint_backend_testing::ElementHandle {
    ui.by_value("browser.row", title)
        .unwrap_or_else(|| panic!("row `{title}`"))
        .1
}

/// Drag a list row onto deck 2: deck 2 loads that track (and nothing else).
#[test]
fn drag_row_onto_deck_loads_it() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let title = ui.fx.tracks[1].1.clone();
    let target = Rect::of(&ui.get("deck2.overview")).centre();
    ui.drag_el(&row(&ui, &title), target);
    assert!(
        ui.wait_until(30.0, |u| deck_title(u, 2) == title),
        "deck 2 shows `{title}`, got `{}`",
        deck_title(&ui, 2)
    );
    assert_ne!(deck_title(&ui, 1), title, "deck 1 untouched");
    // The drag ghost is gone after the drop.
    assert!(!ui.app.ui.global::<crate::DragState>().get_active());
}

/// Double-click (activate) loads into a free deck; the context menu
/// Load to deck ▸ Deck 2 loads into deck 2.
#[test]
fn load_gestures_double_click_and_menu() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let a = ui.fx.tracks[0].1.clone();
    ui.double_click_el(&row(&ui, &a));
    assert!(
        ui.wait_until(30.0, |u| deck_title(u, 1) == a),
        "double-click loads deck 1, got `{}`",
        deck_title(&ui, 1)
    );
    let b = ui.fx.tracks[2].1.clone();
    // The menu opens over a list that is still refreshing after the first
    // load; reopen it if the submenu did not come up.
    let mut loaded = false;
    for _ in 0..5 {
        ui.pump(400);
        ui.right_click_el(&row(&ui, &b));
        if ui.click_menu_item("Load to deck") && ui.click_menu_item("Deck 2") {
            loaded = true;
            break;
        }
        ui.key(Key::Escape);
    }
    assert!(loaded, "Load to deck ▸ Deck 2");
    assert!(
        ui.wait_until(30.0, |u| deck_title(u, 2) == b),
        "menu loads deck 2, got `{}`",
        deck_title(&ui, 2)
    );
}

/// Row context menu: Rating ▸ ★★★★ stores rating 4; Colour ▸ Red stores
/// the colour; Remove from this list removes the playlist entry.
#[test]
fn row_context_menu_edits_the_library() {
    let ui = Ui::open((1440, 900));
    let (id, title) = ui.fx.tracks[2].clone();
    ui.right_click_el(&row(&ui, &title));
    assert!(ui.click_menu_item("Rating"));
    assert!(ui.click_menu_item("★★★★"));
    assert!(
        ui.wait_until(5.0, |u| u.fx.lib().track(id).unwrap().tags.rating == 4),
        "rating 4 in the library"
    );
    ui.right_click_el(&row(&ui, &title));
    assert!(ui.click_menu_item("Colour"));
    assert!(ui.click_menu_item("Red"));
    assert!(
        ui.wait_until(5.0, |u| u.fx.lib().track(id).unwrap().tags.color.is_some()),
        "colour in the library"
    );
    // In a playlist: Remove from this list.
    ui.click(&format!("browser.tree.node{}", ui.fx.playlist.0));
    let first = ui.fx.tracks[0].1.clone();
    assert!(ui.wait_until(5.0, |u| u.by_value("browser.row", &first).is_some()));
    ui.right_click_el(&row(&ui, &first));
    assert!(ui.click_menu_item("Remove from this list"));
    assert!(
        ui.wait_until(5.0, |u| u
            .fx
            .lib()
            .entries(u.fx.playlist)
            .unwrap()
            .is_empty()),
        "entry removed"
    );
}

/// The waveform zone: one stacked full-width lane per deck (2 and 4
/// decks) with the playhead at the horizontal centre.
#[test]
fn waveform_zone_lanes_per_deck() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let lanes = |u: &Ui| (1..=4).filter(|n| u.has(&format!("wave.lane{n}"))).count();
    assert_eq!(lanes(&ui), 2);
    let (l1, l2) = (
        Rect::of(&ui.get("wave.lane1")),
        Rect::of(&ui.get("wave.lane2")),
    );
    assert!(l2.y >= l1.bottom() - 0.5, "lanes stacked");
    assert!(
        l1.w > 0.9 * ui.size().0,
        "lane spans the window ({} of {})",
        l1.w,
        ui.size().0
    );
    let ph = Rect::of(&ui.get("wave.playhead"));
    let lane = Rect::of(&ui.get("wave.lane2"));
    let gutter_centre = ph.x + ph.w / 2.0;
    assert!(
        gutter_centre > lane.x + lane.w * 0.4 && gutter_centre < lane.x + lane.w * 0.6,
        "playhead near the centre: {gutter_centre} in {lane:?}"
    );
    ui.app.ui.invoke_set_deck_count(4);
    ui.pump(300);
    assert_eq!(lanes(&ui), 4);
}

/// Wheel over a shared lane zooms every waveform at once; double-click
/// resets them all.
#[test]
fn waveform_zoom_by_wheel() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let z0 = ui.app.decks.borrow().zoom[0];
    ui.scroll("wave.lane1", 120.0);
    let z1 = ui.app.decks.borrow().zoom[0];
    assert!((z1 - z0).abs() > 1e-6, "zoom changed: {z0} → {z1}");
    assert_eq!(
        ui.app.decks.borrow().zoom[1],
        z1,
        "the shared zone moves every lane"
    );
    ui.scroll("wave.lane1", -240.0);
    assert!(
        (ui.app.decks.borrow().zoom[0] - z1).abs() > 1e-6,
        "zoom changes back the other way"
    );
    ui.double_click("wave.lane1");
    assert_eq!(ui.app.decks.borrow().zoom, [1.0; crate::decks::DECKS]);
}

/// The ± keys live on the deck's own waveform (Club) and move only that deck.
#[test]
fn waveform_zoom_keys_are_per_deck() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let title = ui.fx.tracks[0].1.clone();
    let target = Rect::of(&ui.get("deck1.overview")).centre();
    ui.drag_el(&row(&ui, &title), target);
    assert!(
        ui.wait_until(30.0, |u| deck_title(u, 1) == title),
        "deck 1 loaded"
    );
    // The shared zone keeps one set of keys, at its left; no per-lane keys.
    assert!(!ui.has("wave.zoom-in1"), "no keys in the shared zone");
    ui.app.ui.global::<crate::Club>().invoke_set_enabled(true);
    ui.pump(300);
    assert!(
        ui.has("wave.zoom-in1"),
        "the deck's own waveform carries its keys"
    );
    let before = ui.app.decks.borrow().zoom[0];
    let other = ui.app.decks.borrow().zoom[1];
    ui.click("wave.zoom-in1");
    assert!(
        ui.app.decks.borrow().zoom[0] < before,
        "the + key brings deck 1 closer"
    );
    assert_eq!(
        ui.app.decks.borrow().zoom[1],
        other,
        "deck 2 does not move"
    );
}

/// Splitters: dragging changes the pane size, it persists across a
/// restart, double-click resets it.
#[test]
fn splitters_drag_persist_reset() {
    let ui = Ui::open((1440, 900));
    let upper = Rect::of(&ui.get("browser.upper-splitter"));
    ui.drag_points(
        upper.centre(),
        slint::LogicalPosition::new(upper.centre().x, upper.centre().y + 80.0),
    );
    let h = ui.app.ui.get_upper_height();
    assert!(h > 0.0, "upper height set by the drag: {h}");
    let side = Rect::of(&ui.get("browser.splitter"));
    let w0 = ui.app.ui.get_sidebar_width();
    ui.drag_points(
        side.centre(),
        slint::LogicalPosition::new(side.centre().x + 60.0, side.centre().y),
    );
    let w = ui.app.ui.get_sidebar_width();
    assert!(w > w0 + 30.0, "sidebar wider: {w0} → {w}");
    // Closing the window remembers the sizes; the next start restores them.
    crate::shell::remember_view(&ui.app);
    let Ui { fx, app, .. } = ui;
    let _ = app.ui.hide();
    drop(app);
    let ui = Ui::start(fx, (1440, 900), false);
    assert!(
        (ui.app.ui.get_upper_height() - h).abs() < 1.0,
        "upper height restored"
    );
    assert!(
        (ui.app.ui.get_sidebar_width() - w).abs() < 1.0,
        "sidebar width restored"
    );
    ui.double_click("browser.upper-splitter");
    assert_eq!(
        ui.app.ui.get_upper_height(),
        0.0,
        "double-click resets to the default"
    );
    ui.double_click("browser.splitter");
    assert_eq!(ui.app.ui.get_sidebar_width(), 294.0);
}

/// Preferences > View: colour-blind palette and high contrast switch the
/// theme of the open window and are stored.
#[test]
fn colour_blind_and_high_contrast() {
    let ui = Ui::open((1440, 900));
    ui.click("topbar.settings");
    let prefs = ui
        .app
        .prefs
        .borrow()
        .window
        .as_ref()
        .map(|w| w.clone_strong())
        .expect("Preferences open");
    prefs.set_page("view".into());
    // Tall enough to show the whole View page.
    prefs
        .window()
        .set_size(slint::LogicalSize::new(1000.0, 1400.0));
    ui.pump(200);
    let cb = super::harness::find_all(
        &prefs,
        "prefs.view.colour-blind",
    )
    .next()
    .expect("switch");
    cb.mock_single_click(slint::platform::PointerEventButton::Left);
    let hc = super::harness::find_all(
        &prefs,
        "prefs.view.high-contrast",
    )
    .next()
    .expect("switch");
    hc.mock_single_click(slint::platform::PointerEventButton::Left);
    ui.pump(200);
    let theme = ui.app.ui.global::<crate::Theme>();
    assert!(theme.get_colorblind_safe(), "colour-blind palette on");
    assert!(theme.get_high_contrast(), "high contrast on");
    let stored = ui
        .fx
        .lib()
        .meta(crate::settings::META_SETTINGS)
        .unwrap()
        .unwrap();
    let s = crate::settings::Settings::from_json(&stored);
    assert!(
        s.view.colorblind_safe && s.view.high_contrast,
        "stored in the settings"
    );
}

/// Preferences > View: picking another theme card paints that palette
/// and stores `view.theme`.
#[test]
fn theme_card_changes_ground_and_is_stored() {
    let ui = Ui::open((1440, 900));
    ui.click("topbar.settings");
    let prefs = ui
        .app
        .prefs
        .borrow()
        .window
        .as_ref()
        .map(|w| w.clone_strong())
        .expect("Preferences open");
    prefs.set_page("view".into());
    prefs
        .window()
        .set_size(slint::LogicalSize::new(1000.0, 1600.0));
    ui.pump(200);
    let before = ui.app.ui.global::<crate::Theme>().get_ground();
    assert_eq!(
        (before.red(), before.green(), before.blue()),
        (0x15, 0x15, 0x14),
        "Default is the default ground"
    );
    let nord = super::harness::find_all(&prefs, "prefs.view.theme.nord")
        .next()
        .expect("Nord card");
    nord.mock_single_click(slint::platform::PointerEventButton::Left);
    ui.pump(200);
    let after = ui.app.ui.global::<crate::Theme>().get_ground();
    assert_eq!(
        (after.red(), after.green(), after.blue()),
        (0x2E, 0x34, 0x40),
        "Nord paints its dark ground"
    );
    assert_eq!(
        prefs.global::<crate::Theme>().get_ground(),
        after,
        "Preferences follows the same palette"
    );
    let stored = ui
        .fx
        .lib()
        .meta(crate::settings::META_SETTINGS)
        .unwrap()
        .unwrap();
    let s = crate::settings::Settings::from_json(&stored);
    assert_eq!(s.view.theme, "nord", "stored in the settings");
}

/// Top bar FX / SAMPLER toggles show and hide their panels.
#[test]
fn panel_toggles_show_panels() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    assert!(!ui.has("fx.unit1.on"));
    ui.click("topbar.toggle.fx");
    assert!(
        ui.has("fx.unit1.on") && ui.has("fx.unit2.on"),
        "FX panel shown"
    );
    ui.click("topbar.toggle.sampler");
    assert!(
        ui.has("sampler.slot1") && ui.has("sampler.slot16"),
        "sampler panel shown"
    );
    ui.click("topbar.toggle.fx");
    assert!(!ui.has("fx.unit1.on"), "FX panel hidden again");
}

/// Tempo FX ON in the panel switches the unit on in the engine.
#[test]
fn fx_panel_unit_on() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    crate::engine::ensure_engine(&ui.app);
    ui.click("topbar.toggle.fx");
    ui.click("fx.unit1.on");
    let on = ui.wait_until(5.0, |u| {
        crate::engine::snapshot(&u.app).is_some_and(|s| s.tempo_fx[0].on)
    });
    assert!(on, "unit 1 on in the engine");
}

/// Perform layouts: 2 and 4 decks.
#[test]
fn perform_two_and_four_decks() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    assert!(ui.has("deck1.play") && ui.has("deck2.play") && !ui.has("deck3.play"));
    ui.app.ui.invoke_set_deck_count(4);
    ui.pump(300);
    for d in 1..=4 {
        assert!(ui.has(&format!("deck{d}.play")), "deck {d} shown");
    }
    // Order 1 above 3 left, 2 above 4 right.
    let r = |l: &str| Rect::of(&ui.get(l));
    assert!(r("deck3.play").y > r("deck1.play").y && r("deck2.play").x > r("deck1.play").x);
}

/// Deck header read-outs after a load: title, artist, BPM, time.
#[test]
fn deck_header_readouts() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let (id, title) = ui.fx.tracks[0].clone();
    ui.double_click_el(&row(&ui, &title));
    assert!(ui.wait_until(30.0, |u| {
        deck_title(u, 1) == title
            && super::flows::deck_views(u)
                .first()
                .is_some_and(|d| d.loaded)
    }));
    assert_eq!(ui.value("deck1.artist"), "Test Artist");
    assert!(
        ui.value("deck1.time-remaining").contains(':'),
        "remaining time shown: `{}`",
        ui.value("deck1.time-remaining")
    );
    // BPM once analysed (120 BPM click track).
    let analysed = ui.wait_until(60.0, |u| u.fx.lib().track(id).unwrap().bpm.is_some());
    if analysed {
        assert!(
            ui.wait_until(10.0, |u| u.value("deck1.bpm").starts_with("12")),
            "BPM read-out: `{}`",
            ui.value("deck1.bpm")
        );
    }
    // Playing advances the time.
    let before = ui.value("deck1.time-remaining");
    ui.click("deck1.play");
    assert!(
        ui.wait_until(10.0, |u| u.value("deck1.time-remaining") != before),
        "time runs while playing"
    );
    assert!(deck_views(&ui).iter().any(|d| d.deck == 1 && d.playing));
}

/// Track preview (Prepare): PLAY in the player plays the selected track on
/// the preview deck from the cursor; PLAY again pauses.
#[test]
fn prepare_preview_plays_the_selected_track() {
    let ui = Ui::open((1440, 900));
    let (id, title) = ui.fx.tracks[0].clone();
    ui.click_el(&row(&ui, &title));
    assert!(ui.wait_until(10.0, |u| u.has("player1.play")));
    ui.click("player1.play");
    assert!(
        ui.wait_until(20.0, |u| u
            .app
            .decks
            .borrow()
            .loaded_id(crate::decks::PREVIEW_DECK)
            == Some(id)),
        "the preview deck holds the track"
    );
    assert!(ui.app.ui.get_previewing(), "PLAY is lit while previewing");
    ui.click("player1.play");
    assert!(!ui.app.ui.get_previewing(), "PLAY again pauses");
}

/// Loaded-on-deck indicator: the list row of a loaded track carries the
/// deck's numeral.
#[test]
fn loaded_rows_show_their_deck() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let (id, title) = ui.fx.tracks[1].clone();
    crate::decks::load_track(&ui.app, 1, id, None);
    let deck_of = |u: &Ui| {
        use slint::Model;
        u.app
            .ui
            .get_tracks()
            .iter()
            .find(|r| r.title == title.as_str())
            .map(|r| r.deck)
    };
    assert!(
        ui.wait_until(20.0, |u| deck_of(u) == Some(2)),
        "row shows deck 2, got {:?}",
        deck_of(&ui)
    );
}

/// Memory cue (Prepare): MEMORY in the player toolbar stores a memory cue
/// at the cursor.
#[test]
fn memory_cue_added_in_the_player() {
    let ui = Ui::open((1440, 900));
    let (id, title) = ui.fx.tracks[0].clone();
    ui.click_el(&row(&ui, &title));
    assert!(ui.wait_until(10.0, |u| u.has("player1.memory.set")));
    ui.click("player1.memory.set");
    let stored = ui.wait_until(10.0, |u| {
        u.fx.lib()
            .cues(id)
            .unwrap()
            .iter()
            .any(|c| c.kind == od_core::CueKind::Memory)
    });
    assert!(stored, "a memory cue is in the library");
}

/// Prepare / Perform switch: the decks keep their tracks across the switch.
#[test]
fn mode_switch_keeps_loaded_decks() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    let (id, title) = ui.fx.tracks[2].clone();
    crate::decks::load_track(&ui.app, 0, id, None);
    assert!(ui.wait_until(20.0, |u| deck_title(u, 1) == title));
    ui.click("topbar.mode.prepare");
    assert_eq!(ui.app.ui.get_mode(), "prepare");
    ui.click("topbar.mode.perform");
    assert_eq!(ui.app.ui.get_mode(), "perform");
    assert!(
        ui.wait_until(10.0, |u| deck_title(u, 1) == title),
        "deck 1 still holds `{title}`"
    );
    assert_eq!(ui.app.decks.borrow().loaded_id(0), Some(id));
}

/// Kiosk: the Raspberry Pi configuration opens in Perform on the browse
/// screen (nothing is loaded yet) with touch-sized rows and source keys;
/// DECKS leads to the decks with touch-sized transport keys.
#[test]
fn kiosk_opens_perform_with_touch_targets() {
    let ui = Ui::start(Fixture::new(), (800, 480), true);
    ui.pump(300);
    assert!(ui.app.ui.get_kiosk());
    assert_eq!(
        ui.app.ui.get_mode(),
        "perform",
        "the kiosk starts in Perform"
    );
    assert!(ui.app.ui.get_browser_open(), "on the browse screen");
    let rail = Rect::of(&ui.get("browser.rail.collection"));
    assert!(
        rail.w >= 44.0 && rail.h >= 44.0,
        "the source rail has touch keys: {rail:?}"
    );
    assert!(
        ui.app.ui.global::<crate::Theme>().get_touch(),
        "touch layout"
    );
    assert_eq!(
        ui.app.ui.global::<crate::Theme>().get_row_height(),
        44.0,
        "touch rows"
    );
    ui.click("browser.decks");
    assert!(!ui.app.ui.get_browser_open());
    assert!(
        ui.wait_until(5.0, |u| u.has("deck1.play")),
        "the decks show"
    );
    let play = Rect::of(&ui.get("deck1.play"));
    assert!(
        play.w >= 44.0 && play.h >= 44.0,
        "PLAY is a touch target: {play:?}"
    );
    assert!(ui.has("rec.toggle"), "recording one touch away");
}

/// Crossfader assign grids: a key sends its deck to that side, a second
/// press back to THRU.
#[test]
fn crossfader_assign_keys() {
    let ui = Ui::open((1440, 900));
    perform(&ui);
    crate::engine::ensure_engine(&ui.app);
    ui.pump(300);
    let side = |u: &Ui, d: usize| crate::engine::snapshot(&u.app).map(|s| s.channels[d].xf_assign);
    ui.click("global.xf-a.deck1");
    assert!(
        ui.wait_until(5.0, |u| side(u, 0) == Some(od_engine::XfAssign::A)),
        "deck 1 on side A"
    );
    ui.click("global.xf-b.deck2");
    assert!(
        ui.wait_until(5.0, |u| side(u, 1) == Some(od_engine::XfAssign::B)),
        "deck 2 on side B"
    );
    ui.click("global.xf-a.deck1");
    assert!(
        ui.wait_until(5.0, |u| side(u, 0) == Some(od_engine::XfAssign::Thru)),
        "deck 1 back to THRU"
    );
}

/// The encrypted library dialog: the key is masked, stays out of the
/// accessibility tree and is cleared as soon as the dialog uses it.
#[test]
fn encrypted_import_dialog_clears_the_key() {
    let ui = Ui::start(Fixture::new(), (1400, 900), false);
    ui.app.ui.invoke_menu_action("library.import.encrypted".into());
    ui.pump(100);
    assert!(ui.app.ui.get_encrypted_import_open());
    ui.app.ui.set_encrypted_import_key("fake-key".into());
    ui.pump(100);
    assert_eq!(ui.value("import.encrypted.key"), "");

    // No file chosen yet: asks for one and the key is gone.
    ui.click("import.encrypted.run");
    ui.pump(100);
    assert_eq!(ui.app.ui.get_encrypted_import_key(), "");
    assert!(ui.value("import.encrypted.error").contains("file"));

    // Cancelling closes the dialog and clears it.
    ui.app.ui.set_encrypted_import_key("fake-key".into());
    ui.click("import.encrypted.cancel");
    ui.pump(100);
    assert!(!ui.app.ui.get_encrypted_import_open());
    assert_eq!(ui.app.ui.get_encrypted_import_key(), "");
}

/// SYNC ALL STICKS: every registered stick is synced at once; with the
/// stored "eject when done" each is ejected once it has finished.
#[test]
fn sync_all_sticks_runs_every_stick_and_ejects_when_done() {
    let _volumes = volumes_lock();
    let ui = Ui::open((1440, 900));
    let (pl, track) = (ui.fx.playlist, ui.fx.tracks[0].0);
    let mut sticks = Vec::new();
    {
        let mut lib = ui.fx.lib();
        for name in ["SYNCALL-A", "SYNCALL-B"] {
            let stick = test_env().join("volumes").join(name);
            let _ = std::fs::remove_dir_all(&stick);
            std::fs::create_dir_all(&stick).unwrap();
            let uuid = format!("uuid-{name}-{}", std::process::id());
            let marker = od_format_native::DeviceMarker {
                format_version: od_format_native::FORMAT_VERSION,
                device_uuid: uuid.clone(),
                name: name.into(),
                created_by: "test".into(),
            };
            od_format_native::write_marker(&stick, &marker).unwrap();
            let id = lib
                .register_device(&uuid, name, od_library::DeviceFormats::default())
                .unwrap();
            lib.set_device_nodes(id, &[pl]).unwrap();
            sticks.push(stick);
        }
    }
    ui.app.device_manager.send(od_devices::Command::Refresh);
    assert!(
        ui.wait_until(10.0, |u| !u.app.state.borrow().devices.statuses.is_empty()),
        "the registered sticks are known"
    );
    let first = ui.app.state.borrow().devices.statuses[0].device.id;
    ui.app.ui.invoke_open_device(first.0 as i32);
    assert!(
        ui.wait_until(10.0, |u| u.has("devices.sync-all")),
        "the action is offered once sticks are registered"
    );

    ui.click("devices.eject-when-done");
    assert!(
        ui.app.state.borrow().settings.devices.eject_when_done,
        "the choice is stored"
    );
    ui.click("devices.sync-all");
    let synced = ui.wait_until(40.0, |_| {
        sticks.iter().all(|s| {
            matches!(od_format_native::Stick::open(s),
                Ok(Some(st)) if st.library.track(track).is_ok())
        })
    });
    assert!(synced, "both sticks reached the library's tracks");
    let msg = ui.wait_until(20.0, |u| {
        u.app.state.borrow().devices.statuses.iter().all(|s| s.device.last_sync.is_some())
    });
    assert!(msg, "every stick records its finished sync");
    for s in &sticks {
        let _ = std::fs::remove_dir_all(s);
    }
}

/// Maximum compatibility is a per-stick option, off by default, offered
/// only for sticks that carry the Club player USB format.
#[test]
fn max_compatibility_is_a_per_stick_option() {
    let _volumes = volumes_lock();
    let ui = Ui::open((1440, 900));
    let name = "COMPAT-STICK";
    let stick = test_env().join("volumes").join(name);
    let _ = std::fs::remove_dir_all(&stick);
    std::fs::create_dir_all(&stick).unwrap();
    let uuid = format!("uuid-{name}-{}", std::process::id());
    let marker = od_format_native::DeviceMarker {
        format_version: od_format_native::FORMAT_VERSION,
        device_uuid: uuid.clone(),
        name: name.into(),
        created_by: "test".into(),
    };
    od_format_native::write_marker(&stick, &marker).unwrap();
    let mut lib = ui.fx.lib();
    let id = lib
        .register_device(
            &uuid,
            name,
            od_library::DeviceFormats {
                club_usb: true,
                ..Default::default()
            },
        )
        .unwrap();
    ui.app.device_manager.send(od_devices::Command::Refresh);
    assert!(ui.wait_until(10.0, |u| !u.app.state.borrow().devices.statuses.is_empty()));
    ui.app.ui.invoke_open_device(id.0 as i32);
    ui.pump(200);
    assert!(ui.has("devices.club-usb-compat"), "offered for club sticks");
    assert!(!lib.device(id).unwrap().formats.club_usb_compat, "off by default");
    ui.click("devices.club-usb-compat");
    assert!(
        ui.wait_until(5.0, |_| lib.device(id).unwrap().formats.club_usb_compat),
        "stored per stick"
    );
    let _ = std::fs::remove_dir_all(&stick);
}

/// Preview at another tempo or key: the shift reaches the preview deck, the
/// track and its analysis stay as they are, and it ends when another track
/// is previewed.
#[test]
fn preview_at_another_tempo_and_key() {
    let ui = Ui::open((1440, 900));
    let (id, title) = ui.fx.tracks[0].clone();
    let (other, other_title) = ui.fx.tracks[1].clone();
    ui.click_el(&row(&ui, &title));
    assert!(ui.wait_until(10.0, |u| u.has("player1.tab.shift")));
    ui.click("player1.tab.shift");
    ui.pump(100);
    assert_eq!(ui.value("player1.shift.tempo"), "0 %");
    ui.click("player1.shift.tempo-up");
    ui.click("player1.shift.tempo-up");
    ui.click("player1.shift.key-up");
    ui.pump(100);
    assert_eq!(ui.value("player1.shift.tempo"), "+2 %");
    assert_eq!(ui.value("player1.shift.key"), "+1");
    ui.click("player1.play");
    assert!(
        ui.wait_until(20.0, |u| u.app.decks.borrow().loaded_id(crate::decks::PREVIEW_DECK) == Some(id)),
        "the preview deck holds the track"
    );
    let deck = |ui: &Ui| crate::engine::snapshot(&ui.app).unwrap().decks[crate::decks::PREVIEW_DECK];
    assert!(ui.wait_until(10.0, |u| (deck(u).tempo_fader - 2.0 / 16.0).abs() < 1e-3));
    assert_eq!(deck(&ui).key_shift, 1.0);
    assert!(deck(&ui).keylock, "the key stays while the tempo moves");
    assert_eq!(deck(&ui).tempo_range, od_engine::TempoRange::Sixteen);
    let lib = ui.fx.lib();
    let (before, analysis) = (lib.track(id).unwrap(), lib.analysis(id).unwrap());
    ui.pump(300);
    assert_eq!(lib.track(id).unwrap().bpm, before.bpm, "stored tempo untouched");
    assert_eq!(lib.analysis(id).unwrap(), analysis, "analysis untouched");
    assert!(
        !ui.app.state.borrow().settings.deck.decks[3].master_tempo,
        "not remembered as a deck switch"
    );

    // Another track: the shift ends.
    ui.click_el(&row(&ui, &other_title));
    ui.click("player1.play"); // pauses the preview
    ui.click("player1.play"); // plays the other track
    assert!(
        ui.wait_until(20.0, |u| u.app.decks.borrow().loaded_id(crate::decks::PREVIEW_DECK) == Some(other)),
        "the other track previewing"
    );
    assert!(ui.wait_until(10.0, |u| deck(u).key_shift == 0.0 && deck(u).tempo_fader == 0.0));
    assert!(!deck(&ui).keylock, "the deck's own switch is back");
    assert_eq!(ui.value("player1.shift.tempo"), "0 %");
}

/// Preferences > Analysis offers the BPM ranges for detection; the choice
/// is stored and goes to the analysis worker.
#[test]
fn bpm_range_preference_reaches_the_analysis() {
    let ui = Ui::open((1440, 900));
    ui.app.ui.invoke_open_preferences();
    ui.pump(200);
    let prefs = ui
        .app
        .prefs
        .borrow()
        .window
        .as_ref()
        .map(|w| w.clone_strong())
        .expect("Preferences open");
    prefs.set_page("analysis".into());
    ui.pump(200);
    assert!(
        super::harness::find_all(&prefs, "prefs.analysis.bpm-range")
            .next()
            .is_some(),
        "the BPM range choice is on the page"
    );
    let options: Vec<String> = prefs.get_bpm_options().iter().map(|s| s.to_string()).collect();
    assert_eq!(options, ["70–180", "58–115", "98–195", "118–236", "150–300"]);
    assert_eq!(prefs.get_bpm_range(), 0, "70–180 by default");

    prefs.invoke_choose("analysis.bpm".into(), 3);
    assert_eq!(
        (
            ui.app.state.borrow().settings.analysis.bpm_min,
            ui.app.state.borrow().settings.analysis.bpm_max
        ),
        (118, 236)
    );
    let opts = ui
        .app
        .analysis
        .control
        .lock()
        .unwrap()
        .options
        .clone();
    assert_eq!((opts.min_bpm, opts.max_bpm), (118.0, 236.0));
    let _ = prefs.hide();
}

/// The KEY column sorts around the circle of fifths or by the key text;
/// the choice is in the column menu and is stored.
#[test]
fn key_column_sorts_by_circle_or_alphabet() {
    let ui = Ui::open((1440, 900));
    let (a, b) = (ui.fx.tracks[0].0, ui.fx.tracks[1].0);
    {
        let mut st = ui.app.state.borrow_mut();
        let key = od_core::MusicalKey::parse;
        st.lib.set_key(a, key("10A")).unwrap();
        st.lib.set_key(b, key("2A")).unwrap();
        st.load_rows();
    }
    ui.app.ui.invoke_sort("key".into());
    ui.pump(100);
    let order = |ui: &Ui| {
        let st = ui.app.state.borrow();
        let pos = |id| st.browser.rows.iter().position(|t| t.id == id).unwrap();
        pos(b) < pos(a)
    };
    assert!(order(&ui), "circle of fifths: 2A before 10A");
    assert_eq!(ui.app.state.borrow().settings.browser.key_sort, "circle");

    ui.right_click_el(&ui.get("browser.header.key"));
    assert!(ui.click_menu_item("Sort keys alphabetically"));
    assert!(
        ui.wait_until(5.0, |u| u.app.state.borrow().settings.browser.key_sort == "alpha"),
        "the choice is stored"
    );
    assert!(
        ui.wait_until(5.0, |u| !order(u)),
        "alphabetical by the key shown: 10A before 2A"
    );
}

/// CHECK STICK reads a synced stick back: a row per track with file, cues
/// and grid, and a verdict. A file removed from the stick makes it not
/// ready and is named on its track; after a sync it is ready again.
#[test]
fn stick_check_gives_a_verdict_and_a_row_per_track() {
    let _volumes = volumes_lock();
    let ui = Ui::open((1440, 900));
    let pl = ui.fx.playlist;
    let name = "CHECK-STICK";
    let stick = test_env().join("volumes").join(name);
    let _ = std::fs::remove_dir_all(&stick);
    std::fs::create_dir_all(&stick).unwrap();
    let uuid = format!("uuid-{name}-{}", std::process::id());
    od_format_native::write_marker(
        &stick,
        &od_format_native::DeviceMarker {
            format_version: od_format_native::FORMAT_VERSION,
            device_uuid: uuid.clone(),
            name: name.into(),
            created_by: "test".into(),
        },
    )
    .unwrap();
    let mut lib = ui.fx.lib();
    let id = lib
        .register_device(
            &uuid,
            name,
            od_library::DeviceFormats {
                club_usb: true,
                opendjdecks: true,
                club_usb_compat: false,
            },
        )
        .unwrap();
    lib.set_device_nodes(id, &[pl]).unwrap();
    let wanted = lib.device_tracks(id).unwrap();
    assert!(!wanted.is_empty());
    ui.app.device_manager.send(od_devices::Command::Refresh);
    assert!(ui.wait_until(10.0, |u| u.app.state.borrow().devices.statuses.iter().any(|s| s.device.id == id && s.volume.is_some())));
    ui.app.ui.invoke_open_device(id.0 as i32);
    ui.app.device_manager.send(od_devices::Command::SyncNow(id));
    assert!(
        ui.wait_until(40.0, |_| lib.device(id).unwrap().last_sync.is_some()),
        "the stick is synced"
    );
    let g = ui.app.ui.global::<crate::StickCheck>();
    ui.click("devices.check");
    assert!(g.get_visible());
    assert!(ui.wait_until(20.0, |_| !g.get_running()), "the check finishes");
    assert!(g.get_ready(), "{} | {}", g.get_summary(), g.get_problems());
    assert_eq!(g.get_rows().row_count(), wanted.len());
    assert!(g.get_rows().iter().all(|r| r.file == "ok"));
    assert_eq!(ui.value("devices.check-verdict"), "Ready");
    assert!(g.get_summary().contains("OpenDJDecks + Club player USB"), "{}", g.get_summary());

    // A file goes missing on the stick.
    let native = od_format_native::Stick::open(&stick).unwrap().unwrap();
    let rec = native.library.track(wanted[0].id).unwrap();
    std::fs::remove_file(native.resolve(&rec.path)).unwrap();
    drop(native);
    ui.click("devices.check");
    assert!(ui.wait_until(20.0, |_| !g.get_running()));
    assert!(!g.get_ready());
    assert_eq!(ui.value("devices.check-verdict"), "Not ready");
    let first = g.get_rows().row_data(0).unwrap();
    assert_eq!(first.title, wanted[0].tags.title.as_str(), "problems come first");
    assert_eq!(first.file, "missing");
    ui.click("devices.check-close");
    assert!(!g.get_visible());
    let _ = std::fs::remove_dir_all(&stick);
}
