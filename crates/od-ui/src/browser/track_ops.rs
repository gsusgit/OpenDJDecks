//! File-level track operations from the Info panel and row context menu:
//! - Embedding / removing cover artwork directly in the audio file on disk
//!   (and syncing `library.sqlite` + UI thumbnail caches).
//! - Removing tracks completely from the library and moving their files to
//!   the system Trash (with deck-loaded guard, confirmation, and cache cleanup).

use crate::app::{App, handler};
use crate::{decks, player};
use od_core::TrackId;
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Detects JPEG, PNG or WebP from magic bytes (falling back to extension).
pub(crate) fn detect_image_mime(data: &[u8], path: &Path) -> Option<&'static str> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("png") => Some("image/png"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}

/// Converts a WebP image to JPEG bytes via `ffmpeg` so both audio containers
/// and the UI's PNG/JPEG thumbnail decoder handle it natively.
fn webp_to_jpeg(image_path: &Path) -> Result<Vec<u8>, String> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(image_path)
        .args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "mjpeg", "-"])
        .output()
        .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not convert WebP image: {}", msg.trim()));
    }
    Ok(out.stdout)
}

/// Builds a temporary path in the same directory as `audio` keeping its
/// extension (required by `ffmpeg` to pick the right container muxer).
fn sibling_temp_path(audio: &Path, tag: &str) -> Result<PathBuf, String> {
    let parent = audio
        .parent()
        .ok_or_else(|| "Audio file has no parent directory".to_string())?;
    let stem = audio
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let ext = audio.extension().and_then(|s| s.to_str()).unwrap_or("tmp");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    Ok(parent.join(format!(".{stem}.{tag}-{pid}-{nanos}.{ext}")))
}

/// Embeds `image_path` (`image/jpeg` or `image/png`) as front cover art in
/// `audio` on disk, writing atomically via a sibling temp file.
fn embed_artwork_in_file(audio: &Path, image_path: &Path) -> Result<(), String> {
    if !audio.exists() {
        return Err("Audio file not found on disk".into());
    }
    let ext = audio
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // FLAC: prefer `metaflac` for lossless in-place picture replacement.
    if ext == "flac" {
        let rm = Command::new("metaflac")
            .args(["--remove", "--block-type=PICTURE", "--dont-use-padding"])
            .arg(audio)
            .output();
        if let Ok(rm) = rm
            && rm.status.success()
        {
            let mut import_arg = std::ffi::OsString::from("--import-picture-from=");
            import_arg.push(image_path.as_os_str());
            let imp = Command::new("metaflac")
                .arg(import_arg)
                .arg(audio)
                .output();
            if let Ok(imp) = imp
                && imp.status.success()
            {
                return Ok(());
            }
        }
    }

    let tmp = sibling_temp_path(audio, "odd-art")?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"])
        .arg(audio)
        .arg("-i")
        .arg(image_path)
        .args(["-map", "0:a", "-map", "1:0", "-c", "copy", "-map_metadata", "0"]);
    if ext == "mp3" {
        cmd.args([
            "-id3v2_version",
            "3",
            "-metadata:s:v",
            "title=Album cover",
            "-metadata:s:v",
            "comment=Cover (front)",
        ]);
    } else {
        cmd.args(["-disposition:v", "attached_pic"]);
    }
    cmd.arg(&tmp);

    let out = cmd.output().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed to run ffmpeg: {e}")
    })?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not write artwork to file: {}", err.trim()));
    }
    let meta = fs::metadata(&tmp).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Artwork output missing: {e}")
    })?;
    if meta.len() == 0 {
        let _ = fs::remove_file(&tmp);
        return Err("Artwork writer produced an empty file".into());
    }
    fs::rename(&tmp, audio).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Could not replace audio file: {e}")
    })
}

/// Strips embedded cover pictures from `audio` on disk.
fn strip_artwork_from_file(audio: &Path) -> Result<(), String> {
    if !audio.exists() {
        return Err("Audio file not found on disk".into());
    }
    let ext = audio
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "flac" {
        let rm = Command::new("metaflac")
            .args(["--remove", "--block-type=PICTURE", "--dont-use-padding"])
            .arg(audio)
            .output();
        if let Ok(rm) = rm
            && rm.status.success()
        {
            return Ok(());
        }
    }

    let tmp = sibling_temp_path(audio, "odd-art-rm")?;
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(audio)
        .args(["-map", "0:a", "-c:a", "copy", "-map_metadata", "0"])
        .arg(&tmp)
        .output()
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("Failed to run ffmpeg: {e}")
        })?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not remove artwork from file: {}", err.trim()));
    }
    let meta = fs::metadata(&tmp).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Output file missing: {e}")
    })?;
    if meta.len() == 0 {
        let _ = fs::remove_file(&tmp);
        return Err("Artwork removal produced an empty file".into());
    }
    fs::rename(&tmp, audio).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Could not replace audio file: {e}")
    })
}

/// Invalidates all artwork caches for `track` and refreshes every view showing it.
fn refresh_after_artwork(app: &App, track: TrackId) {
    app.state.borrow_mut().browser.artworks.remove(&(false, track));
    app.browser
        .info_art
        .borrow_mut()
        .retain(|c| c.key.1 != track);
    decks::refresh_artwork(app, track);
    super::refresh_tracks(app);
    super::refresh_info(app);
    player::refresh_minis(app);
}

/// Opens a file dialog to choose a cover image, embeds it into the current
/// track's audio file on disk, updates `library.sqlite`, and refreshes the UI.
pub(crate) fn set_artwork_current(app: &App) {
    if app.guard_read_only() {
        return;
    }
    let Some((id, audio_path)) = ({
        let st = app.state.borrow();
        st.player
            .current
            .and_then(|id| st.lib.track(id).ok().map(|t| (id, st.resolve(&t.path))))
    }) else {
        return;
    };

    let Some(picked) = rfd::FileDialog::new()
        .set_title(od_i18n::tr("Choose cover artwork"))
        .add_filter("Images", &["jpg", "jpeg", "png", "webp"])
        .pick_file()
    else {
        return;
    };

    let raw = match fs::read(&picked) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            app.status("Selected image file is empty");
            return;
        }
        Err(e) => {
            app.status(format!("Could not read image: {e}"));
            return;
        }
    };

    let Some(detected_mime) = detect_image_mime(&raw, &picked) else {
        app.status("Unsupported image format (use JPG, PNG or WebP)");
        return;
    };

    // If WebP, convert to JPEG so both audio tags and the UI thumbnail decoder
    // (png/jpeg) support it seamlessly.
    let (store_bytes, store_mime, embed_path, temp_jpg): (Vec<u8>, &str, PathBuf, Option<PathBuf>) =
        if detected_mime == "image/webp" {
            let jpg = match webp_to_jpeg(&picked) {
                Ok(b) => b,
                Err(e) => {
                    app.status(e);
                    return;
                }
            };
            let tmp_img = std::env::temp_dir().join(format!(
                "odd-cover-{}-{}.jpg",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            ));
            if let Err(e) = fs::write(&tmp_img, &jpg) {
                app.status(format!("Could not prepare cover image: {e}"));
                return;
            }
            (jpg, "image/jpeg", tmp_img.clone(), Some(tmp_img))
        } else {
            (raw, detected_mime, picked.clone(), None)
        };

    let embed_res = embed_artwork_in_file(&audio_path, &embed_path);
    if let Some(t) = temp_jpg {
        let _ = fs::remove_file(t);
    }
    if let Err(e) = embed_res {
        app.status(e);
        return;
    }

    let r = app
        .state
        .borrow_mut()
        .lib
        .set_artwork(id, &store_bytes, store_mime);
    if app.report(r).is_none() {
        return;
    }
    refresh_after_artwork(app, id);
    app.status("Artwork saved to audio file");
}

/// Removes cover art from the current track's audio file on disk and from
/// `library.sqlite`, then refreshes the UI.
pub(crate) fn remove_artwork_current(app: &App) {
    if app.guard_read_only() {
        return;
    }
    let Some((id, audio_path)) = ({
        let st = app.state.borrow();
        st.player
            .current
            .and_then(|id| st.lib.track(id).ok().map(|t| (id, st.resolve(&t.path))))
    }) else {
        return;
    };

    if audio_path.exists()
        && let Err(e) = strip_artwork_from_file(&audio_path)
    {
        app.status(e);
        return;
    }

    let r = app.state.borrow_mut().lib.remove_artwork(id);
    if app.report(r).is_none() {
        return;
    }
    refresh_after_artwork(app, id);
    app.status("Artwork removed from audio file");
}

/// Percent-encodes a path per the FreeDesktop Trash specification.
fn trash_encode_path(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Formats the current UTC time as `YYYY-MM-DDTHH:MM:SS` for `.trashinfo`.
fn trash_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Civil date from Unix day count (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}")
}

/// Moves an existing file to the system Trash (prefers `gio trash`, falls
/// back to FreeDesktop XDG Trash). Never permanently deletes the file.
fn move_to_trash(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }

    if let Ok(out) = Command::new("gio").args(["trash", "--"]).arg(path).output()
        && out.status.success()
    {
        return Ok(());
    }

    // Pure-Rust FreeDesktop XDG Trash fallback.
    let trash_root = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| "Could not locate user Trash directory".to_string())?
        .join("Trash");
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir).map_err(|e| format!("Could not create Trash/files: {e}"))?;
    fs::create_dir_all(&info_dir).map_err(|e| format!("Could not create Trash/info: {e}"))?;

    let base_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let abs_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let info_body = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        trash_encode_path(&abs_path),
        trash_timestamp()
    );

    let mut chosen = None;
    for n in 0u32..10_000 {
        let candidate = if n == 0 {
            base_name.to_string()
        } else {
            format!("{base_name}.{n}")
        };
        let info_path = info_dir.join(format!("{candidate}.trashinfo"));
        let dest_path = files_dir.join(&candidate);
        if dest_path.exists() {
            continue;
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(mut f) => {
                if let Err(e) = f.write_all(info_body.as_bytes()) {
                    let _ = fs::remove_file(&info_path);
                    return Err(format!("Could not write .trashinfo: {e}"));
                }
                chosen = Some((dest_path, info_path));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not create .trashinfo: {e}")),
        }
    }

    let Some((dest_path, info_path)) = chosen else {
        return Err("Could not allocate a unique name in Trash".into());
    };

    if fs::rename(path, &dest_path).is_ok() {
        return Ok(());
    }

    // Cross-device move: copy to Trash first, only unlink source on verified copy.
    match fs::copy(path, &dest_path) {
        Ok(_) => {
            if let Err(e) = fs::remove_file(path) {
                let _ = fs::remove_file(&dest_path);
                let _ = fs::remove_file(&info_path);
                return Err(format!("Could not finish moving file to Trash: {e}"));
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&dest_path);
            let _ = fs::remove_file(&info_path);
            Err(format!("Could not move file to Trash: {e}"))
        }
    }
}

struct RemoveTarget {
    id: TrackId,
    title: String,
    path: PathBuf,
    hash: od_core::ContentHash,
    exists: bool,
}

thread_local! {
    static PENDING_REMOVE: RefCell<Vec<RemoveTarget>> = const { RefCell::new(Vec::new()) };
}

/// Wires the in-app RemoveTrackConfirm modal callbacks once at startup.
pub(crate) fn wire(app: &Rc<App>) {
    let g = app.ui.global::<crate::RemoveTrackConfirm>();
    g.on_cancel(handler!(app, |a| cancel_remove(&a)));
    g.on_confirm(handler!(app, |a| confirm_remove(&a)));
}

fn cancel_remove(app: &App) {
    PENDING_REMOVE.with(|cell| cell.borrow_mut().clear());
    app.ui.global::<crate::RemoveTrackConfirm>().set_open(false);
}

/// Opens the in-app confirmation modal to remove the given tracks from the
/// library and move their files to the system Trash (after checking decks).
pub(crate) fn remove_tracks_with_trash(app: &App, ids: Vec<TrackId>) {
    if app.guard_read_only() || app.guard_locked(crate::perform_lock::Blocked::Delete) {
        return;
    }
    if ids.is_empty() {
        return;
    }

    // 1. Deck guard: never delete a track loaded on any deck. Say so in the
    // same dialog, in its blocked mode (a single OK).
    if let Some((detail, warning)) = loaded_deck_guard_message(app, &ids) {
        show_remove_blocked(app, detail, warning);
        return;
    }

    // 2. Gather track records.
    let targets: Vec<RemoveTarget> = {
        let st = app.state.borrow();
        ids.iter()
            .filter_map(|&id| {
                st.lib.track(id).ok().map(|t| {
                    let path = st.resolve(&t.path);
                    let exists = path.exists();
                    let title = if t.tags.title.is_empty() {
                        path.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Track")
                            .to_string()
                    } else {
                        t.tags.title
                    };
                    RemoveTarget {
                        id,
                        title,
                        path,
                        hash: t.content_hash,
                        exists,
                    }
                })
            })
            .collect()
    };
    if targets.is_empty() {
        return;
    }

    // 3. Populate and open the in-app confirmation modal.
    let (dlg_title, dlg_detail, dlg_warning) = if targets.len() == 1 {
        let t = &targets[0];
        let warning = if t.exists {
            "This will remove the track from the library and move the file to the Trash."
                .to_string()
        } else {
            "The file is already missing on disk. This will remove the track from the library."
                .to_string()
        };
        (
            "REMOVE TRACK".to_string(),
            format!("\"{}\"\n{}", t.title, t.path.display()),
            warning,
        )
    } else {
        let preview: Vec<String> = targets
            .iter()
            .take(5)
            .map(|t| format!("• {}", t.title))
            .collect();
        let more = if targets.len() > 5 {
            format!("\n…and {} more", targets.len() - 5)
        } else {
            String::new()
        };
        (
            format!("REMOVE {} TRACKS", targets.len()),
            format!("{}{more}", preview.join("\n")),
            "This will remove these tracks from the library and move their files to the Trash."
                .to_string(),
        )
    };

    PENDING_REMOVE.with(|cell| *cell.borrow_mut() = targets);
    let g = app.ui.global::<crate::RemoveTrackConfirm>();
    g.set_blocked(false);
    g.set_title(SharedString::from(dlg_title));
    g.set_detail(SharedString::from(dlg_detail));
    g.set_warning(SharedString::from(dlg_warning));
    g.set_open(true);
}

/// Opens the remove dialog in its blocked mode: nothing is removed, the
/// dialog explains why.
fn show_remove_blocked(app: &App, detail: String, warning: String) {
    PENDING_REMOVE.with(|cell| cell.borrow_mut().clear());
    let g = app.ui.global::<crate::RemoveTrackConfirm>();
    g.set_blocked(true);
    g.set_title("CANNOT REMOVE TRACK".into());
    g.set_detail(detail.into());
    g.set_warning(warning.into());
    g.set_open(true);
}

/// Deck guard message for the blocked dialog: what is loaded where, and why
/// it cannot be removed. `None` when no track of `ids` is on a deck.
fn loaded_deck_guard_message(app: &App, ids: &[TrackId]) -> Option<(String, String)> {
    let dk = app.decks.borrow();
    let st = app.state.borrow();
    let mut hits: Vec<(usize, String)> = Vec::new();
    for d in 0..decks::DECKS {
        if let Some(loaded) = dk.loaded_id(d)
            && ids.contains(&loaded)
        {
            let title = st
                .lib
                .track(loaded)
                .ok()
                .map(|t| t.tags.title)
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Track".into());
            hits.push((d, title));
        }
    }
    if hits.is_empty() {
        return None;
    }
    let detail = hits
        .iter()
        .map(|(d, title)| format!("\"{title}\" is loaded on Deck {}.", d + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let warning = if ids.len() > 1 {
        "A track cannot be removed while it is loaded on a deck, so none of the selected tracks were removed. Unload it from the deck first, then try again."
    } else {
        "A track cannot be removed while it is loaded on a deck. Unload it from the deck first, then try again."
    };
    Some((detail, warning.to_string()))
}

fn confirm_remove(app: &App) {
    if app.ui.global::<crate::RemoveTrackConfirm>().get_blocked() {
        cancel_remove(app);
        return;
    }
    app.ui.global::<crate::RemoveTrackConfirm>().set_open(false);
    let targets = PENDING_REMOVE.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    if targets.is_empty() {
        return;
    }
    if app.guard_read_only() || app.guard_locked(crate::perform_lock::Blocked::Delete) {
        return;
    }
    let ids: Vec<TrackId> = targets.iter().map(|t| t.id).collect();
    if let Some((detail, warning)) = loaded_deck_guard_message(app, &ids) {
        show_remove_blocked(app, detail, warning);
        return;
    }

    // Record where the deleted track sits so we can advance to the next row.
    let in_queue = app.ui.get_section() == "queue";
    let prev_row_idx: Option<usize> = {
        let st = app.state.borrow();
        st.player
            .current
            .filter(|c| ids.contains(c))
            .and_then(|c| st.browser.rows.iter().position(|r| r.id == c))
            .or_else(|| st.browser.rows.iter().position(|r| ids.contains(&r.id)))
    };
    let prev_queue_idx: Option<usize> = if in_queue {
        let cur = app.state.borrow().player.current;
        cur.filter(|c| ids.contains(c))
            .and_then(crate::queue::position_of)
            .or_else(|| ids.iter().find_map(|&id| crate::queue::position_of(id)))
    } else {
        None
    };

    // 4. Trash each existing file, then delete its library entry & caches.
    let stem_cache = app.decks.borrow().stem_cache();
    let mut removed = Vec::new();
    let mut first_err: Option<String> = None;
    let mut removed_recording = false;

    for t in &targets {
        if t.exists
            && let Err(e) = move_to_trash(&t.path)
        {
            if first_err.is_none() {
                first_err = Some(e);
            }
            continue;
        }
        // A recording also takes its sidecars (.cue, .txt, .json) to the
        // Trash and leaves the RECORDINGS list.
        let recording = crate::recorder::is_recording(app, &t.path);
        if recording {
            for side in crate::recorder::recording_sidecars(&t.path) {
                if let Err(e) = move_to_trash(&side) {
                    tracing::warn!(error = %e, path = %side.display(), "recording sidecar not moved to Trash");
                }
            }
        }
        let _ = stem_cache.remove(&t.hash);
        let remove_res = {
            let mut st = app.state.borrow_mut();
            let res = st.lib.remove_track(t.id);
            if res.is_ok() {
                st.browser.artworks.remove(&(false, t.id));
                st.browser.previews.remove(&(false, t.id));
            }
            res
        };
        match remove_res {
            Ok(()) => {
                if recording {
                    crate::recorder::forget_recording(app, &t.path);
                    removed_recording = true;
                }
                removed.push(t.id)
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e.to_string());
                }
            }
        }
    }

    if !removed.is_empty() {
        app.browser
            .info_art
            .borrow_mut()
            .retain(|c| !removed.contains(&c.key.1));
        crate::queue::remove_tracks(app, &removed);
        let removed_current = {
            let mut st = app.state.borrow_mut();
            st.browser.selection.clear();
            if st.player.current.is_some_and(|c| removed.contains(&c)) {
                st.player.current = None;
                true
            } else {
                false
            }
        };
        app.refresh_library();
        if removed_current {
            if in_queue {
                let next_id = prev_queue_idx
                    .and_then(crate::queue::next_track_from)
                    .or_else(|| crate::queue::next_track_from(0));
                if let Some(id) = next_id {
                    let mut st = app.state.borrow_mut();
                    st.player.current = Some(id);
                    st.player.cursor = 0.0;
                } else {
                    app.ui.set_info_open(false);
                }
            } else {
                let row_count = app.state.borrow().browser.rows.len();
                if row_count > 0 {
                    let next_idx = prev_row_idx.unwrap_or(0).min(row_count - 1);
                    super::select_row(app, next_idx, false, false);
                } else {
                    app.ui.set_info_open(false);
                }
            }
        }
        super::refresh_info(app);
        player::refresh_minis(app);
        if removed_recording {
            crate::recorder::refresh_list(app);
        }
    }

    if let Some(err) = first_err {
        app.status(err);
    } else if removed.len() == 1 {
        app.status("Track removed and moved to Trash");
    } else {
        app.status(format!("Removed {} track(s) and moved to Trash", removed.len()));
    }
}

/// Removes the track currently shown in the Info panel.
pub(crate) fn remove_current_track(app: &App) {
    let current = app.state.borrow().player.current;
    if let Some(id) = current {
        remove_tracks_with_trash(app, vec![id]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_image_magic_bytes() {
        assert_eq!(
            detect_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0], Path::new("x.bin")),
            Some("image/jpeg")
        );
        assert_eq!(
            detect_image_mime(
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
                Path::new("x.bin")
            ),
            Some("image/png")
        );
        assert_eq!(
            detect_image_mime(b"RIFF1234WEBP", Path::new("x.bin")),
            Some("image/webp")
        );
        assert_eq!(detect_image_mime(b"hello", Path::new("x.txt")), None);
    }

    #[test]
    fn encodes_trash_paths() {
        assert_eq!(
            trash_encode_path(Path::new("/home/gsus/Music/My Track #1.mp3")),
            "/home/gsus/Music/My%20Track%20%231.mp3"
        );
    }
}
