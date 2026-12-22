//! The Soulseek results sit on their columns whatever the text length: the
//! header and every line share the grid in `SoulseekCols` (ui/soulseek.slint).

use super::harness::{Rect, Ui};

fn row(
    title: &str,
    artist: &str,
    format: &str,
    quality: &str,
    size: &str,
    user: &str,
    slots: i32,
) -> crate::SoulseekRow {
    crate::SoulseekRow {
        title: title.into(),
        artist: artist.into(),
        format: format.into(),
        quality: quality.into(),
        size: size.into(),
        user: user.into(),
        slots,
        access: if slots > 0 { "FREE" } else { "QUEUE" }.into(),
        unsupported: false,
        selected: false,
        taken: "".into(),
        taken_text: "".into(),
        taken_progress: 0.0,
    }
}

/// A long handoff or typed query stays whole: the field may clip the view,
/// but the search string itself has no character cap.
#[test]
fn a_long_query_is_kept_in_full() {
    let ui = Ui::open((1440, 900));
    ui.app.ui.invoke_select_section("soulseek".into());
    ui.pump(300);
    let long = "DJ Chun & Leo Guardo & Jordan Arts - Floor Plan (Original Mix)";
    ui.app.ui.set_soulseek_query(long.into());
    ui.pump(100);
    assert_eq!(ui.app.ui.get_soulseek_query(), long);
    assert_eq!(ui.value("soulseek.query"), long);
    let field = Rect::of(&ui.get("soulseek.query"));
    assert!(
        field.w > 320.0,
        "the Soulseek field is wider than the old 320 px cap: {field:?}"
    );

    ui.app.ui.invoke_select_section("beatport".into());
    ui.pump(300);
    ui.app.ui.set_beatport_query(long.into());
    ui.pump(100);
    assert_eq!(ui.app.ui.get_beatport_query(), long);
    assert_eq!(ui.value("beatport.query"), long);
}

/// Three lines with very different text lengths: their cells must not move.
#[test]
fn the_results_sit_under_their_headers() {
    let ui = Ui::open((1440, 900));
    ui.app.ui.invoke_select_section("soulseek".into());
    ui.pump(300);
    let rows = vec![
        row("Short", "A", "MP3", "320k", "15 MB", "u", 1),
        row(
            "A much longer title that elides somewhere in the middle",
            "An artist with a long name",
            "FLAC",
            "VBR",
            "45 MB",
            "a_long_peer_name",
            0,
        ),
        row("X", "", "WAV", "VBR", "66 MB", "z", 0),
    ];
    ui.app
        .ui
        .set_soulseek_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    ui.pump(300);
    for col in ["title", "artist", "format", "bitrate", "size", "user", "slot"] {
        let head = Rect::of(&ui.get(&format!("soulseek.head.{col}")));
        assert!(head.w > 0.0, "{col}: the header keeps a width");
        for i in 0..3 {
            let cell = Rect::of(&ui.get(&format!("soulseek.row{i}.{col}")));
            assert!(
                (cell.x - head.x).abs() < 0.5 && (cell.w - head.w).abs() < 0.5,
                "{col} line {i} does not sit under its header: {cell:?} against {head:?}"
            );
        }
    }
}

/// Choosing a previous search puts it in the field. The search itself may
/// wait for the daemon; the field must still show the chosen query.
#[test]
fn a_recent_search_fills_the_field() {
    let ui = Ui::open((1440, 900));
    ui.app.ui.invoke_select_section("soulseek".into());
    ui.pump(300);
    ui.app.state.borrow_mut().change_settings(|s| {
        s.soulseek.recent_searches = vec!["bicep glue".into()];
    });
    crate::soulseek::refresh(&ui.app);
    ui.pump(100);
    ui.click("soulseek.history");
    assert!(
        ui.wait_until(2.0, |u| u.has("soulseek.history0")),
        "the recent menu opens"
    );
    ui.click("soulseek.history0");
    ui.pump(200);
    assert_eq!(ui.app.ui.get_soulseek_query(), "bicep glue");
    assert_eq!(ui.value("soulseek.query"), "bicep glue");
}
