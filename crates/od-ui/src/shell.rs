//! Shell: window set-up, mode and section switches, pane sizes (persisted
//! in the library meta), the status band and key bindings.

use crate::app::{App, handler};
use crate::keymap::{Chord, Context};
use crate::settings::Settings;
use crate::state::AppConfig;
use crate::{AppWindow, browser, devices, recorder};
use slint::{ComponentHandle, SharedString};
use std::rc::Rc;

/// Pane size limits (logical px), shared with the splitters in `app.slint`.
pub const SIDEBAR_MIN: f32 = 180.0;
pub const SIDEBAR_MAX: f32 = 480.0;

const META_NODE: &str = "ui.node";
const META_TRACK: &str = "ui.track";
const META_SECTION: &str = "ui.section";
const META_CLUB: &str = "ui.club";
const META_MODE: &str = "ui.mode";
/// [70] The view of CREATE (MELODY, DRUMS or THEORY).
const META_CREATE_VIEW: &str = "ui.create_view";
const META_SIDEBAR: &str = "ui.sidebar_width";
const META_UPPER: &str = "ui.upper_height";
pub(crate) const META_LAYOUT: &str = "ui.prepare_layout";

/// Prepare layouts: the player above the browser, 2 players (a compact
/// second player below), dual (two compact players side by side), simple
/// (one compact player) and the full browser.
pub(crate) const PREPARE_LAYOUTS: [&str; 5] = ["player", "two", "dual", "simple", "browser"];

/// Switches the Prepare layout (and to Prepare); unknown names are ignored.
pub(crate) fn set_prepare_layout(app: &App, layout: &str) {
    if !PREPARE_LAYOUTS.contains(&layout) {
        return;
    }
    app.ui.set_prepare_layout(layout.into());
    if app.ui.get_mode() != "prepare" && !app.state.borrow().config.kiosk {
        app.ui.set_mode("prepare".into());
    }
    let _ = app.state.borrow_mut().lib.set_meta(META_LAYOUT, layout);
    crate::player::refresh_minis(app);
}

/// The next Prepare layout (the top-bar switch).
pub(crate) fn next_layout(current: &str) -> &'static str {
    let i = PREPARE_LAYOUTS
        .iter()
        .position(|l| *l == current)
        .unwrap_or(0);
    PREPARE_LAYOUTS[(i + 1) % PREPARE_LAYOUTS.len()]
}

/// Top-bar panel switches: "mixer", "mix-preview" (Mix Preview) or "rec"
/// (recording section / bar). Stored in the settings.
pub(crate) fn toggle_panel(app: &App, which: &str) {
    let on = {
        let p = &app.state.borrow().settings.perform;
        !match which {
            "mixer" => p.mixer_panel,
            "mix-preview" => p.mix_preview_panel,
            _ => p.rec_panel,
        }
    };
    app.state.borrow_mut().change_settings(|s| match which {
        "mixer" => s.perform.mixer_panel = on,
        "mix-preview" => s.perform.mix_preview_panel = on,
        _ => s.perform.rec_panel = on,
    });
    apply_panels(app);
}

/// Shows the panels as the settings say.
pub(crate) fn apply_panels(app: &App) {
    let p = app.state.borrow().settings.perform.clone();
    app.ui.set_mixer_panel(p.mixer_panel);
    app.ui.set_mix_preview_panel(p.mix_preview_panel);
    app.ui.set_rec_panel(p.rec_panel);
}

/// Status band summary of the open list: "12 TRACKS · 1:02:03 · 84.2 MB"
/// and the selection count when more than one row is selected.
pub(crate) fn list_summary(count: usize, seconds: f64, bytes: u64, selected: usize) -> String {
    let mut s = od_i18n::trf(
        "{} TRACKS  ·  {}  ·  {}",
        &[
            &count,
            &crate::format::time(seconds),
            &crate::format::bytes(bytes),
        ],
    );
    if selected > 1 {
        s.push_str("  ·  ");
        s.push_str(&od_i18n::trf("{} SELECTED", &[&selected]));
    }
    s
}

/// Theme, language, kiosk and window size.
pub(crate) fn setup_window(ui: &AppWindow, config: &AppConfig, settings: &Settings) {
    apply_language(&settings.language());
    ui.set_kiosk(config.kiosk);
    ui.global::<crate::Theme>().set_touch(config.kiosk);
    apply_theme(&ui.global::<crate::Theme>(), settings, config.lite);
    ui.set_show_phrases(settings.view.phrases);
    ui.set_show_phrases_overview(settings.view.phrases_overview);
    ui.global::<crate::DeckTime>().set_mode(settings.view.deck_time.clone().into());
    apply_browser_style(ui, settings, config.kiosk || settings.view.touch_layout);
    ui.set_ground_texture(crate::render::ground_texture());
    if config.kiosk {
        ui.set_mode("perform".into());
        // Nothing is loaded yet: start on the browse screen.
        ui.set_browser_open(true);
    }
    match config.window {
        Some((w, h)) => {
            let size = slint::LogicalSize::new(w as f32, h as f32);
            ui.window().set_size(size);
            // The first layout pass may resize the window; apply again once shown.
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(150), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.window().set_size(size);
                }
            });
        }
        None if config.kiosk => ui.window().set_fullscreen(true),
        None => {}
    }
}

/// Selects the interface language.
///
/// "de…" is German and "es…" is Spanish. Anything else, including an empty
/// system locale, is English. If the chosen catalogue is not bundled, the
/// interface stays in English.
pub(crate) fn apply_language(lang: &str) {
    let (code, which) = if lang.starts_with("de") {
        ("de", od_i18n::Language::German)
    } else if lang.starts_with("es") {
        ("es", od_i18n::Language::Spanish)
    } else {
        ("en", od_i18n::Language::English)
    };
    if code != "en" {
        if let Err(e) = slint::select_bundled_translation(code) {
            tracing::warn!(error = %e, language = code, "translation unavailable, using English");
            let _ = slint::select_bundled_translation("en");
            od_i18n::set_language(od_i18n::Language::English);
            return;
        }
    } else {
        // The source strings are English.
        let _ = slint::select_bundled_translation("en");
    }
    od_i18n::set_language(which);
}

/// Track table text size and row height (Preferences > View > Browser);
/// the kiosk keeps its 44 px touch rows.
pub(crate) fn apply_browser_style(ui: &AppWindow, settings: &Settings, kiosk: bool) {
    let size = settings.browser.font_size as f32;
    ui.global::<crate::TableStyle>().set_text(size);
    let row = if kiosk {
        44.0
    } else {
        settings.row_height().max(size + 10.0)
    };
    ui.global::<crate::Theme>().set_row_height(row);
    ui.set_density(settings.browser.line_spacing.clone().into());
}

/// Palette, contrast and motion of one window's theme.
pub(crate) fn apply_theme(theme: &crate::Theme<'_>, settings: &Settings, lite: bool) {
    // The text size preference scales the whole interface's type, not just
    // the track list (14 is the default, 1:1).
    theme.set_text_scale(settings.browser.font_size as f32 / 14.0);
    theme.set_colorblind_safe(settings.view.colorblind_safe);
    theme.set_high_contrast(settings.view.high_contrast);
    // Low-CPU mode (and with it the Lite profile) has no decorative motion.
    theme.set_motion(!settings.view.reduced_motion && !lite && !settings.view.low_cpu);
    theme.set_phrase_names(settings.view.phrase_types != "colors");
    crate::appearance::apply(theme, &settings.view.appearance);
    crate::palette::paint(theme, &settings.view);
    let palette = crate::palette::resolve(
        &settings.view.theme,
        theme.get_light(),
        settings.view.high_contrast,
        settings.view.colorblind_safe,
    );
    if crate::palette::set_active(palette) {
        crate::render::bump_generation();
    }
    crate::render::set_colorblind_safe(settings.view.colorblind_safe);
    theme.set_calm_wave(settings.view.calm_waveform);
    theme.set_touch_mode(settings.view.touch_layout);
    crate::render::set_calm_waveform(settings.view.calm_waveform);
    crate::render::set_waveform_style(&settings.view.waveform);
    crate::render::set_waveform_colours([
        settings.view.waveform_low.as_str(),
        settings.view.waveform_mid.as_str(),
        settings.view.waveform_high.as_str(),
    ]);
}

/// Parses a stored pane size.
fn pane(v: Option<String>) -> Option<f32> {
    v.and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
}

/// Restores the last list, track, section, mode and pane sizes.
pub(crate) fn restore_view(app: &App) {
    let (node, track, section, mode, sidebar, upper) = {
        let st = app.state.borrow();
        let get = |k: &str| st.lib.meta(k).ok().flatten();
        (
            get(META_NODE)
                .and_then(|v| v.parse::<i64>().ok())
                .map(od_library::NodeId),
            get(META_TRACK)
                .and_then(|v| v.parse::<i64>().ok())
                .map(od_core::TrackId),
            get(META_SECTION),
            get(META_MODE),
            pane(get(META_SIDEBAR)),
            pane(get(META_UPPER)),
        )
    };
    browser::restore(app, node, track);
    devices::select_default(app);
    if let Some(s) = section {
        app.ui.set_section(s.into());
    }
    if let Some(w) = sidebar {
        app.ui.set_sidebar_width(w.clamp(SIDEBAR_MIN, SIDEBAR_MAX));
    }
    if let Some(h) = upper {
        app.ui.set_upper_height(h.max(0.0));
    }
    if let Some(m) = mode.filter(|_| !app.state.borrow().config.kiosk) {
        app.ui.set_mode(m.into());
    }
    let layout = app.state.borrow().lib.meta(META_LAYOUT).ok().flatten();
    if let Some(l) = layout.filter(|l| PREPARE_LAYOUTS.contains(&l.as_str())) {
        app.ui.set_prepare_layout(l.into());
    }
    let view = app.state.borrow().lib.meta(META_CREATE_VIEW).ok().flatten();
    if let Some(v) = view {
        crate::create::set_view(app, &v);
    }
    let on = app.state.borrow().lib.meta(META_CLUB).ok().flatten();
    if on.as_deref() == Some("1") {
        crate::club::set_enabled(app, true);
    }
}

/// Remembers the view for the next start (best effort).
pub(crate) fn remember_view(app: &App) {
    let mut st = app.state.borrow_mut();
    let node = st
        .browser
        .node
        .map(|n| n.0.to_string())
        .unwrap_or_else(|| "-1".into());
    let track = st
        .player
        .current
        .map(|t| t.0.to_string())
        .unwrap_or_default();
    let _ = st.lib.set_meta(META_NODE, &node);
    let _ = st.lib.set_meta(META_TRACK, &track);
    let _ = st.lib.set_meta(META_SECTION, app.ui.get_section().as_str());
    let _ = st.lib.set_meta(META_MODE, app.ui.get_mode().as_str());
    let create_view = app.ui.global::<crate::Create>().get_view();
    let _ = st.lib.set_meta(META_CREATE_VIEW, create_view.as_str());
    let _ = st
        .lib
        .set_meta(META_SIDEBAR, &app.ui.get_sidebar_width().to_string());
    let _ = st
        .lib
        .set_meta(META_UPPER, &app.ui.get_upper_height().to_string());
    let on = app.ui.global::<crate::Club>().get_enabled();
    let _ = st.lib.set_meta(META_CLUB, if on { "1" } else { "0" });
}

/// Status band: undo label and analysis progress.
pub(crate) fn refresh_status(app: &App) {
    let st = app.state.borrow();
    let journal = st.lib.journal(1).unwrap_or_default();
    app.ui.set_undo_label(
        journal
            .first()
            .filter(|j| !j.undone)
            .map(|j| od_i18n::translate_message(&j.label).to_uppercase())
            .unwrap_or_default()
            .into(),
    );
    let range = bpm_range_text(st.settings.analysis.bpm_min, st.settings.analysis.bpm_max);
    app.ui.set_bpm_range_text(range.as_str().into());
    match analysis_band(st.analysis) {
        Some((progress, (done, total))) => {
            app.ui.set_analysis_progress(progress);
            app.ui.set_analysis_text(
                od_i18n::trf("ANALYSING {}/{} · {} BPM", &[&done, &total, &range]).into(),
            );
        }
        None => {
            app.ui.set_analysis_progress(0.0);
            app.ui.set_analysis_text(SharedString::new());
        }
    }
}

/// The active BPM detection range, as the analysis uses it: "70–180".
pub(crate) fn bpm_range_text(min: u32, max: u32) -> String {
    format!("{min}–{max}")
}

/// Progress fraction while analysis runs.
fn analysis_band((done, total): (usize, usize)) -> Option<(f32, (usize, usize))> {
    (total > 0 && done < total).then(|| (done as f32 / total as f32, (done, total)))
}

/// Keyboard: every key press goes through the keymap (Preferences >
/// Keyboard); unbound keys are left to the focused element.
fn key(app: &Rc<App>, text: &str, control: bool, meta: bool, alt: bool, shift: bool) -> bool {
    if app.ui.global::<crate::Help>().get_on() {
        return crate::help::key(app, text, control, meta);
    }
    // The remove-track dialog is modal: Esc closes it, Return confirms (or
    // closes it when it only explains that a loaded track cannot be removed),
    // and no other key reaches the app behind it.
    // The shared confirmation modal (quit while playing, archive export)
    // is modal too: Esc cancels, Return confirms, nothing else gets through.
    if app.ui.global::<crate::ConfirmDialog>().get_open() {
        let plain = !control && !meta && !alt;
        let g = app.ui.global::<crate::ConfirmDialog>();
        if plain && text == "\u{1b}" {
            g.invoke_cancel();
        } else if plain && (text == "\n" || text == "\r") {
            g.invoke_confirm();
        }
        return true;
    }
    if app.ui.global::<crate::RemoveTrackConfirm>().get_open() {
        let plain = !control && !meta && !alt;
        let g = app.ui.global::<crate::RemoveTrackConfirm>();
        if plain && text == "\u{1b}" {
            g.invoke_cancel();
        } else if plain && (text == "\n" || text == "\r") {
            if g.get_blocked() {
                g.invoke_cancel();
            } else {
                g.invoke_confirm();
            }
        }
        return true;
    }
    let Some(chord) = Chord::from_event(text, control, meta, alt, shift, app.prefs.borrow().layout)
    else {
        return false;
    };
    let mode = if app.ui.get_mode() == "perform" {
        Context::Perform
    } else {
        Context::Prepare
    };
    // EDIT GRID: its own keys first, the rest of Prepare's after.
    let editing = mode == Context::Prepare && crate::grid_edit::active();
    let id = {
        let st = app.state.borrow();
        editing
            .then(|| st.keymap.lookup(&chord, Context::GridEdit))
            .flatten()
            .or_else(|| st.keymap.lookup(&chord, mode))
            .map(|a| a.id.clone())
    };
    match id {
        // Esc in Prepare is BACK TO PERFORM only after EDIT on a deck.
        Some(id) if id == "prepare.back-to-perform" && !crate::edit_in_prepare::from_perform() => false,
        Some(id) => {
            tracing::debug!(%chord, id, "key");
            crate::commands::run(app, &id);
            true
        }
        // `?` opens the help where no shortcut takes it (F12 always does).
        None if text == "?" && !control && !meta && !alt => {
            crate::help::toggle(app);
            true
        }
        None => false,
    }
}

/// The shortcut a tooltip shows for a keymap action: its bindings in
/// effect, as the platform writes them ("" when unbound or unknown).
pub(crate) fn shortcut_text(keymap: &crate::keymap::Keymap, id: &str) -> String {
    let platform = keymap.platform();
    keymap
        .bindings(id)
        .iter()
        .map(|c| c.display(platform))
        .collect::<Vec<_>>()
        .join("  ·  ")
}

/// Tooltips of a window look up the current binding when they open.
pub(crate) fn wire_tooltips(app: &Rc<App>, tips: &crate::TooltipState<'_>) {
    tips.on_name_for(|id, label, tip| crate::a11y::name_for(&id, &label, &tip).into());
    let weak = Rc::downgrade(app);
    tips.on_describe(move |tip, command| {
        let Some(app) = weak.upgrade() else {
            return tip;
        };
        let keys = if command.is_empty() {
            String::new()
        } else {
            shortcut_text(&app.state.borrow().keymap, command.as_str())
        };
        crate::a11y::describe(&tip, &keys).into()
    });
    let weak = Rc::downgrade(app);
    tips.on_shortcut_for(move |id| {
        let Some(app) = weak.upgrade() else {
            return SharedString::new();
        };
        let st = app.state.borrow();
        shortcut_text(&st.keymap, id.as_str()).into()
    });
}

pub(crate) fn wire(app: &Rc<App>) {
    let ui = &app.ui;
    wire_tooltips(app, &ui.global::<crate::TooltipState>());
    apply_panels(app);
    crate::mix_preview::wire(app);
    crate::preferences::store_stick_settings(app);
    crate::import::wire(app);
    ui.on_select_section(handler!(app, |a, s: SharedString| {
        a.ui.set_section(s.clone());
        match s.as_str() {
            "devices" => {
                devices::select_default(&a);
                devices::refresh(&a);
            }
            "recordings" => recorder::refresh_list(&a),
            "soulseek" => crate::soulseek::opened(&a),
            "beatport" => crate::beatport::opened(&a),
            "spotify" => crate::spotify::opened(&a),
            _ => {}
        }
    }));
    ui.on_rows_visible(handler!(app, |a, first: i32, count: i32| {
        crate::browser::rows_visible(&a, first, count)
    }));
    ui.on_set_mode(handler!(app, |a, m: SharedString| {
        a.ui.set_mode(m);
        crate::edit_in_prepare::mode_changed(&a);
    }));
    ui.on_undo(handler!(app, |a| a.undo()));
    ui.on_redo(handler!(app, |a| a.redo()));
    let weak = Rc::downgrade(app);
    ui.on_key_pressed(move |text, control, meta, alt, shift| {
        let Some(app) = weak.upgrade() else {
            return false;
        };
        key(&app, text.as_str(), control, meta, alt, shift)
    });
    ui.on_key_released(handler!(app, |a, text: SharedString| {
        crate::commands::release(&a, text.as_str())
    }));
    ui.on_open_preferences(handler!(app, |a| crate::preferences::open(&a)));
    ui.on_cycle_layout(handler!(app, |a| {
        if a.ui.get_mode() == "perform" {
            crate::decks::cycle_perform_layout(&a);
            return;
        }
        let next = next_layout(a.ui.get_prepare_layout().as_str());
        set_prepare_layout(&a, next);
    }));
    // Files from Finder / the file manager.
    ui.on_drop_accepts(|data| data.has_file_paths());
    ui.on_files_dropped(handler!(
        app,
        |a, data: slint::DataTransfer, target: i32| {
            let paths: Vec<std::path::PathBuf> = data
                .file_paths()
                .map(|p| p.map(|p| p.to_path_buf()).collect())
                .unwrap_or_default();
            crate::import::files_dropped(&a, paths, target);
        }
    ));
    crate::import::wire_native_drop(app);
    let weak = Rc::downgrade(app);
    ui.on_menu_action(move |id| {
        if let Some(app) = weak.upgrade() {
            crate::commands::run(&app, id.as_str());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_shortcut_follows_the_keymap() {
        use crate::keymap::{Chord, Keymap, Platform};
        let mut k = Keymap::new(Platform::Mac);
        assert_eq!(shortcut_text(&k, "deck1.play"), "Z");
        assert_eq!(
            shortcut_text(&k, "prefs.open"),
            Chord::parse("Mod+,", Platform::Mac)
                .unwrap()
                .display(Platform::Mac)
        );
        let p = Chord::parse("Shift+P", Platform::Mac).unwrap();
        k.set("deck1.play", vec![p.clone()]);
        assert_eq!(shortcut_text(&k, "deck1.play"), p.display(Platform::Mac));
        k.set("deck1.play", Vec::new());
        assert_eq!(shortcut_text(&k, "deck1.play"), "");
        assert_eq!(shortcut_text(&k, "no.such"), "");
    }

    #[test]
    fn layouts_cycle() {
        assert_eq!(next_layout("player"), "two");
        assert_eq!(next_layout("two"), "dual");
        assert_eq!(next_layout("dual"), "simple");
        assert_eq!(next_layout("simple"), "browser");
        assert_eq!(next_layout("browser"), "player");
        assert_eq!(next_layout("unknown"), "two");
    }

    #[test]
    fn list_summary_counts_time_size_and_selection() {
        // Language-neutral checks (other tests may switch the language).
        let s = list_summary(12, 3723.0, 84_200_000, 1);
        assert!(
            s.starts_with("12 ") && s.contains("1:02:03") && s.ends_with("84 MB"),
            "{s}"
        );
        let sel = list_summary(3, 60.0, 0, 2);
        assert!(
            sel.len() > list_summary(3, 60.0, 0, 1).len() && sel.contains(" 2 "),
            "{sel}"
        );
    }

    #[test]
    fn pane_sizes_parse() {
        assert_eq!(pane(Some("312.5".into())), Some(312.5));
        assert_eq!(pane(Some("NaN".into())), None);
        assert_eq!(pane(Some("wide".into())), None);
        assert_eq!(pane(None), None);
    }

    #[test]
    fn analysis_band_only_while_running() {
        assert_eq!(analysis_band((0, 0)), None);
        assert_eq!(analysis_band((4, 4)), None);
        assert_eq!(analysis_band((1, 4)), Some((0.25, (1, 4))));
    }
}

/// Room the macOS window buttons need at the left of the top bar (the
/// title bar is drawn over the content); none in full screen and elsewhere.
pub(crate) fn chrome_inset(app: &App) -> f32 {
    if cfg!(target_os = "macos") && !app.state.borrow().config.kiosk && !app.state.borrow().config.headless {
        if app.ui.window().is_fullscreen() { 0.0 } else { 70.0 }
    } else {
        0.0
    }
}

/// Keeps the top bar's room for the window buttons current (they hide in
/// full screen, also when entered with the green button).
pub(crate) fn tick_chrome(app: &App) {
    integrate_title_bar(app);
    let inset = chrome_inset(app);
    if (app.ui.get_chrome_inset() - inset).abs() > 0.5 {
        app.ui.set_chrome_inset(inset);
    }
}

/// macOS: once the main window exists, its title bar turns transparent and
/// the content runs under it, so the window buttons sit in the top bar.
#[cfg(target_os = "macos")]
fn integrate_title_bar(app: &App) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.get()) || app.state.borrow().config.kiosk || app.state.borrow().config.headless {
        return;
    }
    let done = app.ui.window().with_winit_window(|w| {
        let Ok(handle) = w.window_handle() else { return false };
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return false };
        // SAFETY: winit's content view lives as long as its window, and this
        // runs on the main (UI) thread.
        let view: &objc2_app_kit::NSView = unsafe { h.ns_view.cast().as_ref() };
        let Some(win) = view.window() else { return false };
        win.setTitlebarAppearsTransparent(true);
        win.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
        win.setStyleMask(win.styleMask() | objc2_app_kit::NSWindowStyleMask::FullSizeContentView);
        true
    });
    if done == Some(true) {
        DONE.with(|d| d.set(true));
    }
}

#[cfg(not(target_os = "macos"))]
fn integrate_title_bar(_app: &App) {}

/// The top bar's empty space moves the window (macOS: no title bar of its
/// own); a double-click there zooms it, as a title bar does.
pub(crate) fn wire_window_chrome(app: &Rc<App>) {
    use slint::winit_030::WinitWindowAccessor;
    app.ui.on_window_drag(handler!(app, |a| {
        a.ui.window().with_winit_window(|w| {
            let _ = w.drag_window();
        });
    }));
    app.ui.on_window_zoom(handler!(app, |a| {
        a.ui.window().with_winit_window(|w| w.set_maximized(!w.is_maximized()));
    }));
}
