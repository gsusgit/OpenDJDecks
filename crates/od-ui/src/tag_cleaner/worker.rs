//! Background worker, plan merger, preview modal sync, and safe apply for
//! automated tag cleaning.
//!
//! Runs file inspection, catalogue lookups (Discogs, MusicBrainz, iTunes),
//! optional AI disambiguation, and artwork download off the UI thread,
//! presents a before -> after preview in TagCleanDialog, and applies
//! approved changes to disk + library.sqlite with automatic backups and a
//! loaded-deck guard.

use crate::app::{App, handler};
use crate::models::model;
use crate::settings::TagCleanerSettings;
use crate::tag_cleaner::catalog::{self, CatalogCandidate};
use crate::tag_cleaner::creds::{self, Credentials};
use crate::tag_cleaner::engine::{self, TagPlan, TrackInspection};
use crate::tag_cleaner::provider::{self, AiTagSuggestion};
use crossbeam_channel::{Receiver, Sender, unbounded};
use od_core::TrackId;
use slint::{ComponentHandle, Image, SharedString};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Complete before/after proposal for one track, ready for preview & apply.
#[derive(Clone, Debug)]
pub(crate) struct TrackProposal {
    pub track_id: TrackId,
    pub path: PathBuf,
    pub before: TrackInspection,
    pub plan: TagPlan,
    /// Short provenance note, e.g. "Discogs + AI", "MusicBrainz + iTunes", "Deterministic".
    pub source_note: String,
    /// Non-fatal AI fallback warning, if AI was enabled and failed.
    pub ai_warning: Option<String>,
    /// Downloaded replacement artwork bytes + MIME (also attached to plan.new_artwork).
    pub artwork_bytes: Option<(Vec<u8>, String)>,
    /// Whether the user kept this row checked for Apply (defaults to plan.has_changes()).
    pub selected: bool,
}

/// Live progress of the background tag-cleaning analysis batch.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorkerProgress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub current_file: String,
    pub stage: String,
}

enum WorkerMsg {
    Progress { done: usize, total: usize, file: String },
    Stage(String),
    Proposal(TrackProposal),
    Error(String),
    Finished,
}

/// Runtime state held on App.
#[derive(Default)]
pub(crate) struct TagCleanerRuntime {
    pub open: bool,
    pub progress: WorkerProgress,
    pub proposals: Vec<TrackProposal>,
    pub last_error: Option<String>,
    rx: Option<Receiver<WorkerMsg>>,
    cancel: Arc<AtomicBool>,
}

/// Wires the TagClean Slint global callbacks once at app startup.
pub(crate) fn wire(app: &Rc<App>) {
    let g = app.ui.global::<crate::TagClean>();
    g.on_toggle_row(handler!(app, |a, idx: i32| toggle_row(&a, idx)));
    g.on_cancel(handler!(app, |a| close_and_cancel(&a)));
    g.on_apply(handler!(app, |a| apply_selected(&a)));
}

/// Launches auto-clean analysis for the single track currently shown in INFO.
pub(crate) fn start_for_current(app: &App) {
    if app.guard_read_only() {
        return;
    }
    let pairs: Vec<(TrackId, PathBuf)> = {
        let st = app.state.borrow();
        let selected: Vec<(TrackId, PathBuf)> = if st.explorer.open.is_none()
            && app.ui.get_section() == "library"
        {
            st.selected_ids()
                .into_iter()
                .filter_map(|id| st.lib.track(id).ok().map(|t| (id, st.resolve(&t.path))))
                .collect()
        } else {
            Vec::new()
        };
        if !selected.is_empty() {
            selected
        } else {
            st.player
                .current
                .and_then(|id| st.lib.track(id).ok().map(|t| (id, st.resolve(&t.path))))
                .into_iter()
                .collect()
        }
    };
    if pairs.is_empty() {
        app.status("Select a track first");
        return;
    }
    start_analyze(app, pairs);
}

/// Launches auto-clean analysis for the currently selected browser track(s).
pub(crate) fn start_for_selection(app: &App) {
    if app.guard_read_only() {
        return;
    }
    let pairs: Vec<(TrackId, PathBuf)> = {
        let st = app.state.borrow();
        st.selected_ids()
            .into_iter()
            .filter_map(|id| st.lib.track(id).ok().map(|t| (id, st.resolve(&t.path))))
            .collect()
    };
    if pairs.is_empty() {
        app.status("Select one or more tracks first");
        return;
    }
    start_analyze(app, pairs);
}

/// Merges deterministic hygiene fixes, top catalogue match, and optional AI
/// suggestion into one TagPlan. Never overwrites valid existing fields with
/// empty strings and never touches BPM, Key, or Rating.
pub(crate) fn merge_proposal(
    insp: &TrackInspection,
    candidates: &[CatalogCandidate],
    ai: Option<&AiTagSuggestion>,
    cfg: &TagCleanerSettings,
) -> (TagPlan, Option<String>) {
    let mut plan = engine::build_deterministic_plan(insp, cfg);
    let mut artwork_url: Option<String> = None;

    // 1. Fill missing fields from the top-ranked catalogue match (when confident enough).
    if let Some(top) = candidates.first().filter(|c| c.score >= 0.35) {
        fill_if_missing(
            &mut plan.title,
            insp.title.as_deref(),
            &top.title,
            "Title",
            &mut plan.summary,
        );
        fill_if_missing(
            &mut plan.artist,
            insp.artist.as_deref(),
            &top.artist,
            "Artist",
            &mut plan.summary,
        );
        fill_if_missing(
            &mut plan.album,
            insp.album.as_deref(),
            &top.album,
            "Album",
            &mut plan.summary,
        );
        fill_if_missing(
            &mut plan.album_artist,
            insp.album_artist.as_deref(),
            &top.album_artist,
            "Album Artist",
            &mut plan.summary,
        );
        // Genre: the top match, else the best real genre from the other
        // confident candidates (Discogs > iTunes > MusicBrainz). A junk
        // genre already in the file (djpool.co, Other, ...) counts as missing.
        let genre = if !engine::is_junk_genre(&top.genre) {
            Some(top.genre.trim().to_string())
        } else {
            best_fallback_genre(candidates)
        };
        if let Some(g) = genre {
            fill_genre_if_missing_or_junk(
                &mut plan.genre,
                insp.genre.as_deref(),
                &g,
                &mut plan.summary,
            );
        }
        fill_if_missing(
            &mut plan.label,
            insp.label.as_deref(),
            &top.label,
            "Label",
            &mut plan.summary,
        );
        if insp.year.is_none() && plan.year.is_none() {
            if let Some(y) = top.year {
                plan.year = Some(y);
                plan.summary.push(format!("Year: {y}"));
            }
        }
        if insp.track_number.is_none() && plan.track_number.is_none() {
            if let Some(tn) = top.track_number {
                plan.track_number = Some(tn);
                plan.summary.push(format!("Track #: {tn}"));
            }
        }
        if top.compilation && insp.compilation != Some(true) {
            plan.compilation = Some(true);
            plan.summary.push("Compilation: true".to_string());
        }
        if cfg.fetch_artwork && insp.pictures.is_empty() {
            artwork_url = top.artwork_url.clone();
        }
    }

    // 2. Overlay non-empty AI disambiguation suggestions.
    if let Some(s) = ai {
        apply_ai_str(
            &mut plan.title,
            insp.title.as_deref(),
            s.title.as_deref(),
            "Title",
            &mut plan.summary,
        );
        apply_ai_str(
            &mut plan.artist,
            insp.artist.as_deref(),
            s.artist.as_deref(),
            "Artist",
            &mut plan.summary,
        );
        apply_ai_str(
            &mut plan.album_artist,
            insp.album_artist.as_deref(),
            s.album_artist.as_deref(),
            "Album Artist",
            &mut plan.summary,
        );
        apply_ai_str(
            &mut plan.album,
            insp.album.as_deref(),
            s.album.as_deref(),
            "Album",
            &mut plan.summary,
        );
        // AI may fill a missing/junk genre but never replaces a real one.
        if let Some(g) = s.genre.as_deref().map(str::trim).filter(|g| !engine::is_junk_genre(g)) {
            let current_missing = insp
                .genre
                .as_deref()
                .map(engine::is_junk_genre)
                .unwrap_or(true);
            let plan_missing = plan
                .genre
                .as_deref()
                .map(engine::is_junk_genre)
                .unwrap_or(true);
            if current_missing && plan_missing && insp.genre.as_deref().map(str::trim) != Some(g) {
                plan.summary.push(format!("Genre (AI): '{g}'"));
                plan.genre = Some(g.to_string());
            }
        }
        apply_ai_str(
            &mut plan.label,
            insp.label.as_deref(),
            s.label.as_deref(),
            "Label",
            &mut plan.summary,
        );
        if let Some(y) = s.year.filter(|y| (1900..=2100).contains(y)) {
            if insp.year != Some(y) {
                plan.year = Some(y);
                plan.summary.push(format!("Year: {y}"));
            }
        }
        if let Some(tn) = s.track_number.filter(|&n| n > 0 && n <= 200) {
            if insp.track_number != Some(tn) {
                plan.track_number = Some(tn);
                plan.summary.push(format!("Track #: {tn}"));
            }
        }
        if let Some(comp) = s.compilation {
            if insp.compilation != Some(comp) {
                plan.compilation = Some(comp);
                plan.summary.push(format!("Compilation: {comp}"));
            }
        }
        if cfg.fetch_artwork && insp.pictures.is_empty() {
            if let Some(u) = s
                .artwork_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                artwork_url = Some(u.to_string());
            }
        }
    }

    // 3. Recompute optional filename rename if enabled and artist/title became available.
    if cfg.rename_files {
        let eff_artist = plan.artist.as_deref().or(insp.artist.as_deref());
        let eff_title = plan.title.as_deref().or(insp.title.as_deref());
        if let (Some(a), Some(t), Some(ext)) = (
            eff_artist.filter(|s| !s.trim().is_empty()),
            eff_title.filter(|s| !s.trim().is_empty()),
            insp.path.extension().and_then(|e| e.to_str()),
        ) {
            let candidate = format!("{} - {}.{ext}", sanitize_part(a), sanitize_part(t));
            let current = insp
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if candidate != current {
                plan.new_filename = Some(candidate);
            }
        }
    }

    (plan, artwork_url)
}

/// Starts analyzing a batch of tracks on a background thread and opens the modal.
pub(crate) fn start_analyze(app: &App, tracks: Vec<(TrackId, PathBuf)>) {
    cancel(app);
    if tracks.is_empty() {
        return;
    }

    let cfg = app.state.borrow().settings.tag_cleaner.clone();
    let creds = creds::load();
    let total = tracks.len();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel_flag);
    let (tx, rx) = unbounded();

    {
        let mut rt = app.tag_cleaner.borrow_mut();
        rt.open = true;
        rt.proposals.clear();
        rt.last_error = None;
        rt.progress = WorkerProgress {
            running: true,
            done: 0,
            total,
            current_file: String::new(),
            stage: "Reading file tags…".to_string(),
        };
        rt.rx = Some(rx);
        rt.cancel = cancel_flag;
    }
    sync_dialog(app);

    std::thread::Builder::new()
        .name("od-tag-cleaner".into())
        .spawn(move || {
            for (idx, (track_id, path)) in tracks.into_iter().enumerate() {
                if cancel_worker.load(Ordering::Relaxed) {
                    break;
                }
                let file_label = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let _ = tx.send(WorkerMsg::Progress {
                    done: idx,
                    total,
                    file: file_label,
                });

                match analyze_one(track_id, path, &cfg, &creds, &tx) {
                    Ok(proposal) => {
                        let _ = tx.send(WorkerMsg::Proposal(proposal));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerMsg::Error(e));
                    }
                }
            }
            let _ = tx.send(WorkerMsg::Finished);
        })
        .ok();
}

/// Signals any running tag-cleaner worker thread to stop.
pub(crate) fn cancel(app: &App) {
    let mut rt = app.tag_cleaner.borrow_mut();
    rt.cancel.store(true, Ordering::Relaxed);
    rt.progress.running = false;
    rt.rx = None;
}

fn close_and_cancel(app: &App) {
    cancel(app);
    {
        let mut rt = app.tag_cleaner.borrow_mut();
        rt.open = false;
        rt.proposals.clear();
        rt.last_error = None;
    }
    sync_dialog(app);
}

fn toggle_row(app: &App, idx: i32) {
    if idx < 0 {
        return;
    }
    {
        let mut rt = app.tag_cleaner.borrow_mut();
        if let Some(p) = rt.proposals.get_mut(idx as usize) {
            if p.plan.has_changes() {
                p.selected = !p.selected;
            }
        }
    }
    sync_dialog(app);
}

/// Drains worker messages into app.tag_cleaner and refreshes TagCleanDialog.
/// Called from App::tick().
pub(crate) fn poll(app: &App) -> bool {
    let mut changed = false;
    let mut finished = false;
    {
        let mut rt = app.tag_cleaner.borrow_mut();
        let msgs: Vec<WorkerMsg> = rt
            .rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for msg in msgs {
            changed = true;
            match msg {
                WorkerMsg::Progress { done, total, file } => {
                    rt.progress.running = true;
                    rt.progress.done = done;
                    rt.progress.total = total;
                    rt.progress.current_file = file;
                    rt.progress.stage = "Reading file tags…".to_string();
                }
                WorkerMsg::Stage(stage) => {
                    rt.progress.stage = stage;
                }
                WorkerMsg::Proposal(p) => {
                    rt.progress.done = (rt.progress.done + 1).min(rt.progress.total);
                    rt.proposals.push(p);
                }
                WorkerMsg::Error(e) => {
                    rt.progress.done = (rt.progress.done + 1).min(rt.progress.total);
                    rt.last_error = Some(e);
                }
                WorkerMsg::Finished => {
                    rt.progress.running = false;
                    rt.progress.current_file.clear();
                    rt.progress.stage.clear();
                    finished = true;
                }
            }
        }
        if finished {
            rt.rx = None;
        }
    }
    if changed {
        sync_dialog(app);
    }
    changed
}

/// Pushes current TagCleanerRuntime state into the TagClean Slint global.
fn sync_dialog(app: &App) {
    let (open, busy, progress_text, stage_text, progress_ratio, header_note, error_text, rows, can_apply) = {
        let rt = app.tag_cleaner.borrow();
        let open = rt.open;
        let busy = rt.progress.running;
        let total = rt.progress.total.max(1);
        let done = rt.progress.done.min(total);
        let progress_ratio = (done as f32) / (total as f32);
        let progress_text = if rt.progress.current_file.is_empty() {
            format!("Analyzing {} / {}…", done + 1, rt.progress.total.max(1))
        } else {
            format!(
                "Analyzing {} / {}: {}…",
                (done + 1).min(rt.progress.total.max(1)),
                rt.progress.total.max(1),
                rt.progress.current_file
            )
        };

        let with_changes = rt.proposals.iter().filter(|p| p.plan.has_changes()).count();
        let header_note = if busy {
            format!("{} track(s)", rt.progress.total)
        } else {
            format!(
                "{} analyzed · {} with changes",
                rt.proposals.len(),
                with_changes
            )
        };
        let error_text = rt.last_error.clone().unwrap_or_default();

        let mut can_apply = false;
        let rows: Vec<crate::TagCleanRow> = rt
            .proposals
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let has_changes = p.plan.has_changes();
                if has_changes && p.selected {
                    can_apply = true;
                }
                let track_label = format_track_label(p);
                let diff_summary = format_diff_summary(&p.before, &p.plan);
                let rename_note = p
                    .plan
                    .new_filename
                    .as_ref()
                    .map(|n| {
                        let cur = p
                            .path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        format!("Rename: {cur} → {n}")
                    })
                    .unwrap_or_default();
                let (has_new_art, new_art) = p
                    .artwork_bytes
                    .as_ref()
                    .and_then(|(bytes, _)| crate::render::artwork_thumbnail(bytes, 56))
                    .map(|img| (true, img))
                    .unwrap_or_else(|| (false, Image::default()));

                crate::TagCleanRow {
                    index: i as i32,
                    selected: p.selected,
                    has_changes,
                    track_label: SharedString::from(track_label),
                    source_note: SharedString::from(p.source_note.as_str()),
                    warning: SharedString::from(p.ai_warning.as_deref().unwrap_or("")),
                    diff_summary: SharedString::from(diff_summary),
                    has_new_art,
                    new_art,
                    rename_note: SharedString::from(rename_note),
                }
            })
            .collect();

        (
            open,
            busy,
            progress_text,
            rt.progress.stage.clone(),
            progress_ratio,
            header_note,
            error_text,
            rows,
            can_apply,
        )
    };

    let g = app.ui.global::<crate::TagClean>();
    g.set_open(open);
    g.set_busy(busy);
    g.set_progress_text(SharedString::from(progress_text));
    g.set_stage_text(SharedString::from(stage_text));
    g.set_progress_ratio(progress_ratio);
    g.set_header_note(SharedString::from(header_note));
    g.set_error_text(SharedString::from(error_text));
    g.set_rows(model(rows));
    g.set_can_apply(can_apply);
}

/// Applies all user-approved proposals to disk, syncs library.sqlite,
/// invalidates artwork caches, and refreshes the UI.
fn apply_selected(app: &App) {
    if app.guard_read_only() {
        return;
    }

    // 1. Snapshot loaded deck track IDs first (short borrow, never held across writes).
    let loaded_ids: Vec<TrackId> = {
        let dk = app.decks.borrow();
        (0..crate::decks::DECKS)
            .filter_map(|d| dk.loaded_id(d))
            .collect()
    };

    // 2. Snapshot settings and take proposals out of runtime.
    let cfg = app.state.borrow().settings.tag_cleaner.clone();
    let proposals: Vec<TrackProposal> = {
        let mut rt = app.tag_cleaner.borrow_mut();
        rt.open = false;
        rt.last_error = None;
        std::mem::take(&mut rt.proposals)
    };
    sync_dialog(app);

    let mut applied = 0usize;
    let mut skipped_loaded = 0usize;
    let mut failed = 0usize;
    let mut any_backup = false;

    for proposal in proposals {
        if !proposal.selected || !proposal.plan.has_changes() {
            continue;
        }
        if loaded_ids.contains(&proposal.track_id) {
            skipped_loaded += 1;
            continue;
        }

        match engine::apply_plan(&proposal.path, &proposal.plan, &cfg) {
            Ok(outcome) => {
                if outcome.backup_path.is_some() {
                    any_backup = true;
                }
                let id = proposal.track_id;

                // Sync library.sqlite + invalidate table artwork cache in one short borrow.
                {
                    let mut st = app.state.borrow_mut();
                    if let Ok(rec) = st.lib.track(id) {
                        let mut tags = rec.tags;
                        if let Some(ref v) = proposal.plan.title {
                            tags.title = v.clone();
                        }
                        if let Some(ref v) = proposal.plan.artist {
                            tags.artist = v.clone();
                        }
                        if let Some(ref v) = proposal.plan.album {
                            tags.album = v.clone();
                        }
                        if let Some(ref v) = proposal.plan.genre {
                            tags.genre = v.clone();
                        }
                        if let Some(ref v) = proposal.plan.label {
                            tags.label = v.clone();
                        }
                        if let Some(y) = proposal.plan.year {
                            tags.year = Some(y);
                        }
                        if let Some(tn) = proposal.plan.track_number {
                            tags.track_number = Some(tn);
                        }
                        if let Some(ref c) = proposal.plan.comment {
                            tags.comment = c.clone().unwrap_or_default();
                        }
                        if let Err(e) = st.lib.set_tags(id, tags) {
                            tracing::warn!(error = %e, "failed to sync cleaned tags to library");
                        }
                    }

                    if let Some((ref bytes, ref mime)) = proposal.artwork_bytes {
                        if let Err(e) = st.lib.set_artwork(id, bytes, mime) {
                            tracing::warn!(error = %e, "failed to sync artwork to library");
                        }
                    }

                    if outcome.renamed {
                        if let Err(e) = st.lib.set_track_path(id, &outcome.final_path) {
                            tracing::warn!(error = %e, "failed to sync renamed path to library");
                        }
                    }

                    st.browser.artworks.remove(&(false, id));
                }

                // Invalidate INFO artwork cache and deck artwork.
                app.browser
                    .info_art
                    .borrow_mut()
                    .retain(|c| c.key.1 != id);
                crate::decks::refresh_artwork(app, id);
                applied += 1;
            }
            Err(e) => {
                tracing::warn!(path = %proposal.path.display(), error = %e, "tag clean apply failed");
                failed += 1;
            }
        }
    }

    // 3. Refresh UI views.
    if applied > 0 {
        app.refresh_library();
        crate::browser::refresh_info(app);
        crate::player::refresh_minis(app);
    }

    // 4. Concise status message.
    let mut parts = Vec::new();
    if applied > 0 {
        let noun = if applied == 1 { "track" } else { "tracks" };
        if any_backup {
            parts.push(format!("Cleaned {applied} {noun} (backup saved)"));
        } else {
            parts.push(format!("Cleaned {applied} {noun}"));
        }
    }
    if skipped_loaded > 0 {
        parts.push(format!(
            "skipped {skipped_loaded} loaded on a deck (unload first)"
        ));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed (see log)"));
    }
    if parts.is_empty() {
        app.status("No tag changes applied");
    } else {
        app.status(parts.join(" · "));
    }
}

fn format_track_label(p: &TrackProposal) -> String {
    let artist = p.before.artist.as_deref().unwrap_or("").trim();
    let title = p.before.title.as_deref().unwrap_or("").trim();
    if !artist.is_empty() && !title.is_empty() {
        return format!("{artist} — {title}");
    }
    if !title.is_empty() {
        return title.to_string();
    }
    p.path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Track")
        .to_string()
}

fn format_diff_summary(before: &TrackInspection, plan: &TagPlan) -> String {
    let mut lines = Vec::new();
    push_str_diff(&mut lines, "Title", before.title.as_deref(), plan.title.as_deref());
    push_str_diff(&mut lines, "Artist", before.artist.as_deref(), plan.artist.as_deref());
    push_str_diff(
        &mut lines,
        "Album Artist",
        before.album_artist.as_deref(),
        plan.album_artist.as_deref(),
    );
    push_str_diff(&mut lines, "Album", before.album.as_deref(), plan.album.as_deref());
    push_str_diff(&mut lines, "Genre", before.genre.as_deref(), plan.genre.as_deref());
    push_str_diff(&mut lines, "Label", before.label.as_deref(), plan.label.as_deref());
    if let Some(y) = plan.year {
        let old = before
            .year
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".to_string());
        lines.push(format!("Year: {old} → {y}"));
    }
    if let Some(tn) = plan.track_number {
        let old = before
            .track_number
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".to_string());
        lines.push(format!("Track #: {old} → {tn}"));
    }
    if let Some(ref c) = plan.comment {
        match c {
            Some(text) => lines.push(format!("Comment: → {text}")),
            None => lines.push("Comment: remove junk/scene comment".to_string()),
        }
    }
    if plan.compilation == Some(true) {
        lines.push("Compilation: true".to_string());
    }
    if plan.cleanup_junk {
        lines.push("Junk/encoder/URL tags cleaned".to_string());
    }
    if plan.fix_cover {
        lines.push("Cover MIME / CoverFront normalized".to_string());
    }
    if plan.new_artwork.is_some() {
        lines.push("New cover artwork will be embedded".to_string());
    }
    lines.join("\n")
}

fn push_str_diff(lines: &mut Vec<String>, label: &str, before: Option<&str>, after: Option<&str>) {
    let Some(new_val) = after else { return };
    let old_val = before
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    lines.push(format!("{label}: {old_val} → {new_val}"));
}

fn analyze_one(
    track_id: TrackId,
    path: PathBuf,
    cfg: &TagCleanerSettings,
    creds: &Credentials,
    tx: &Sender<WorkerMsg>,
) -> Result<TrackProposal, String> {
    let _ = tx.send(WorkerMsg::Stage("Reading file tags…".to_string()));
    let before = engine::inspect_file(&path)?;
    let _ = tx.send(WorkerMsg::Stage(
        "Querying Discogs, MusicBrainz & iTunes…".to_string(),
    ));
    let candidates = catalog::search_candidates(&before, creds);

    let ai_warning: Option<String> = None;
    let ai_suggestion = if cfg.ai_provider != "off" && !cfg.ai_provider.is_empty() {
        let _ = tx.send(WorkerMsg::Stage("Disambiguating with AI…".to_string()));
        match provider::disambiguate_with_ai(&before, &candidates, cfg, creds) {
            Ok(s) => Some(s),
            Err(e) => {
                // AI is optional: the proposal is still built from the file tags
                // and the catalogue candidates, so a failed AI step is not an
                // error of the auto-tag result. Keep it in the log only and do
                // not show it as a warning on the row (#46).
                tracing::debug!(error = %e, "AI disambiguation fell back to deterministic+catalog");
                None
            }
        }
    } else {
        None
    };

    let (mut plan, artwork_url) =
        merge_proposal(&before, &candidates, ai_suggestion.as_ref(), cfg);

    let mut artwork_bytes = None;
    if cfg.fetch_artwork && before.pictures.is_empty() {
        if let Some(url) = artwork_url {
            let _ = tx.send(WorkerMsg::Stage("Downloading cover artwork…".to_string()));
            match catalog::download_artwork(&url) {
                Ok(img) => {
                    plan.new_artwork = Some(img.clone());
                    plan.summary
                        .push("Embed fetched front cover artwork".to_string());
                    artwork_bytes = Some(img);
                }
                Err(e) => {
                    tracing::debug!(url = %url, error = %e, "artwork download skipped");
                }
            }
        }
    }

    let source_note = build_source_note(&candidates, ai_suggestion.is_some());
    let selected = plan.has_changes();

    Ok(TrackProposal {
        track_id,
        path,
        before,
        plan,
        source_note,
        ai_warning,
        artwork_bytes,
        selected,
    })
}

fn build_source_note(candidates: &[CatalogCandidate], used_ai: bool) -> String {
    let mut sources: Vec<&str> = Vec::new();
    for c in candidates {
        if !sources.contains(&c.source.as_str()) {
            sources.push(c.source.as_str());
        }
    }
    let mut note = if sources.is_empty() {
        "Deterministic".to_string()
    } else {
        sources.join(" + ")
    };
    if used_ai {
        note.push_str(" + AI");
    }
    note
}

/// Best real genre among confident candidates after the top one, preferring
/// Discogs (style/genre), then iTunes, then MusicBrainz tags; ties keep the
/// higher score (candidates are sorted by score).
fn best_fallback_genre(candidates: &[CatalogCandidate]) -> Option<String> {
    fn rank(source: &str) -> u8 {
        match source {
            "Discogs" => 0,
            "iTunes" => 1,
            "MusicBrainz" => 2,
            _ => 3,
        }
    }
    candidates
        .iter()
        .filter(|c| c.score >= 0.35 && !engine::is_junk_genre(&c.genre))
        .enumerate()
        .min_by_key(|(i, c)| (rank(&c.source), *i))
        .map(|(_, c)| c.genre.trim().to_string())
}

/// Like [`fill_if_missing`] for the genre, also replacing a junk genre.
fn fill_genre_if_missing_or_junk(
    slot: &mut Option<String>,
    existing: Option<&str>,
    candidate: &str,
    summary: &mut Vec<String>,
) {
    let cand = candidate.trim();
    if engine::is_junk_genre(cand) {
        return;
    }
    if slot.as_deref().is_some_and(|s| !engine::is_junk_genre(s)) {
        return;
    }
    let existing_junk = existing.map(engine::is_junk_genre).unwrap_or(true);
    if !existing_junk {
        return;
    }
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(old) => summary.push(format!("Genre: '{old}' -> '{cand}'")),
        None => summary.push(format!("Genre: '{cand}'")),
    }
    *slot = Some(cand.to_string());
}

fn fill_if_missing(
    slot: &mut Option<String>,
    existing: Option<&str>,
    candidate: &str,
    label: &str,
    summary: &mut Vec<String>,
) {
    let cand = candidate.trim();
    if cand.is_empty() || slot.is_some() {
        return;
    }
    if existing.map(|s| s.trim().is_empty()).unwrap_or(true) {
        *slot = Some(cand.to_string());
        summary.push(format!("{label}: '{cand}'"));
    }
}

fn apply_ai_str(
    slot: &mut Option<String>,
    existing: Option<&str>,
    suggested: Option<&str>,
    label: &str,
    summary: &mut Vec<String>,
) {
    let Some(s) = suggested.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if existing.map(str::trim) == Some(s) {
        return;
    }
    *slot = Some(s.to_string());
    summary.push(format!("{label} (AI): '{s}'"));
}

fn sanitize_part(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches('.')
        .trim()
        .to_string()
}
