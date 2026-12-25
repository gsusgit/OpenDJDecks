//! Pure-Rust audio tag inspection, deterministic cleanup, and safe writing
//! powered by `lofty`.
//!
//! Mirrors the deterministic rules of a DJ library tag cleaner without
//! depending on external scripts or Python:
//! - Strips junk/encoder/URL/scene frames and zero BPMs
//! - Normalizes whitespace, leading track numbers in titles, and remix/edit
//!   casing
//! - Verifies embedded artwork MIME against actual magic bytes and normalizes
//!   single-cover `PictureType` to `CoverFront`
//! - Backs up original files before writing (never touching `/tmp`)
//! - Optionally renames files to sanitized `Artist - Title.ext` without
//!   overwriting existing files

use crate::settings::TagCleanerSettings;
use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::{Accessor, AudioFile, ItemKey, TagExt, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::items::Timestamp;
use lofty::tag::{Tag, TagItem};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Summary of one embedded cover picture.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PictureInfo {
    pub index: usize,
    pub pic_type: String,
    pub declared_mime: String,
    pub detected_mime: Option<String>,
    pub bytes: usize,
    pub mime_mismatch: bool,
    pub non_front_single: bool,
}

/// Complete read-only inspection of one audio file.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub(crate) struct TrackInspection {
    pub path: PathBuf,
    pub format: String,
    pub duration_secs: u64,
    pub bitrate_kbps: Option<u32>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub year: Option<u16>,
    pub track_number: Option<u32>,
    pub comment: Option<String>,
    pub compilation: Option<bool>,
    pub pictures: Vec<PictureInfo>,
    pub junk_keys: Vec<String>,
    pub has_format_specific_items: bool,
    pub issues: Vec<String>,
}

/// Proposed metadata, artwork, and optional filename changes for a track.
#[derive(Clone, Debug, Default)]
pub(crate) struct TagPlan {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub year: Option<u16>,
    pub track_number: Option<u32>,
    /// `Some(None)` removes the comment; `Some(Some(s))` sets it; `None` leaves it as-is.
    pub comment: Option<Option<String>>,
    pub compilation: Option<bool>,
    pub cleanup_junk: bool,
    pub fix_cover: bool,
    /// Optional replacement cover art: `(image_bytes, mime_string)`.
    pub new_artwork: Option<(Vec<u8>, String)>,
    /// Optional new filename (file name only, in the same directory).
    pub new_filename: Option<String>,
    /// Human-readable list of planned changes for preview UI.
    pub summary: Vec<String>,
}

impl TagPlan {
    pub fn has_changes(&self) -> bool {
        self.title.is_some()
            || self.artist.is_some()
            || self.album_artist.is_some()
            || self.album.is_some()
            || self.genre.is_some()
            || self.label.is_some()
            || self.year.is_some()
            || self.track_number.is_some()
            || self.comment.is_some()
            || self.compilation.is_some()
            || self.cleanup_junk
            || self.fix_cover
            || self.new_artwork.is_some()
            || self.new_filename.is_some()
    }
}

/// Result of applying a `TagPlan` to disk.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct ApplyOutcome {
    pub final_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub renamed: bool,
    pub changes_applied: usize,
}

/// Reads tags, audio properties, embedded pictures, and detects tag hygiene
/// issues without modifying the file.
pub(crate) fn inspect_file(path: &Path) -> Result<TrackInspection, String> {
    let tagged_file = Probe::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .guess_file_type()
        .map_err(|e| format!("guess file type {}: {e}", path.display()))?
        .read()
        .map_err(|e| format!("read tags {}: {e}", path.display()))?;

    let props = tagged_file.properties();
    let mut insp = TrackInspection {
        path: path.to_path_buf(),
        format: format!("{:?}", tagged_file.file_type()),
        duration_secs: props.duration().as_secs(),
        bitrate_kbps: props.audio_bitrate().or_else(|| props.overall_bitrate()),
        ..Default::default()
    };

    if let Some(tag) = tagged_file.primary_tag().or_else(|| tagged_file.first_tag()) {
        insp.title = tag.title().map(|s| s.into_owned());
        insp.artist = tag.artist().map(|s| s.into_owned());
        insp.album = tag.album().map(|s| s.into_owned());
        insp.genre = tag.genre().map(|s| s.into_owned());
        insp.comment = tag.comment().map(|s| s.into_owned());
        insp.track_number = tag.track();
        insp.year = extract_year(tag);
        insp.album_artist = tag.get_string(ItemKey::AlbumArtist).map(str::to_string);
        insp.label = tag
            .get_string(ItemKey::Label)
            .or_else(|| tag.get_string(ItemKey::Publisher))
            .map(str::to_string);
        insp.compilation = tag
            .get_string(ItemKey::FlagCompilation)
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        insp.has_format_specific_items = tag.has_format_specific_items();

        let mut seen_singletons: HashSet<ItemKey> = HashSet::new();
        for item in tag.items() {
            let key = item.key();
            if is_junk_key(key) {
                insp.junk_keys.push(format!("{key:?}"));
                continue;
            }
            if matches!(key, ItemKey::Bpm | ItemKey::IntegerBpm) {
                if let Some(t) = item.value().text() {
                    let trimmed = t.trim();
                    if trimmed == "0" || trimmed == "0.0" || trimmed == "0.00" {
                        insp.junk_keys.push(format!("{key:?}=0"));
                    }
                }
            }
            if key == ItemKey::Comment {
                if let Some(t) = item.value().text() {
                    if is_junk_comment(t) {
                        insp.junk_keys.push("Comment(junk)".to_string());
                    }
                }
            }
            if is_singleton_key(key) && !seen_singletons.insert(key) {
                insp.junk_keys.push(format!("Duplicate({key:?})"));
            }
        }

        let pics = tag.pictures();
        let single_cover = pics.len() == 1;
        for (idx, pic) in pics.iter().enumerate() {
            let declared = pic
                .mime_type()
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            let detected = detect_image_mime(pic.data()).map(str::to_string);
            let mime_mismatch = detected
                .as_deref()
                .is_some_and(|det| !declared.eq_ignore_ascii_case(det));
            let non_front_single = single_cover && pic.pic_type() != PictureType::CoverFront;
            insp.pictures.push(PictureInfo {
                index: idx,
                pic_type: format!("{:?}", pic.pic_type()),
                declared_mime: declared,
                detected_mime: detected,
                bytes: pic.data().len(),
                mime_mismatch,
                non_front_single,
            });
        }
    }

    // Collect human-readable issues.
    if is_blank(insp.title.as_deref()) {
        insp.issues.push("Missing title".to_string());
    }
    if is_blank(insp.artist.as_deref()) {
        insp.issues.push("Missing artist".to_string());
    }
    if is_blank(insp.album.as_deref()) {
        insp.issues.push("Missing album".to_string());
    }
    if insp.genre.as_deref().map(is_junk_genre).unwrap_or(true) {
        insp.issues.push("Missing/junk genre".to_string());
    }
    if let Some(t) = insp.title.as_deref() {
        let cleaned = clean_title(t).0;
        if cleaned != t {
            insp.issues.push(format!("Title formatting: '{t}' -> '{cleaned}'"));
        }
    }
    for (field, val) in [
        ("Artist", insp.artist.as_deref()),
        ("Album", insp.album.as_deref()),
        ("Genre", insp.genre.as_deref()),
    ] {
        if let Some(v) = val {
            if collapse_ws(v) != v {
                insp.issues.push(format!("{field} has extra whitespace"));
            }
        }
    }
    if !insp.junk_keys.is_empty() || insp.has_format_specific_items {
        insp.issues.push(format!(
            "Junk/format-specific tags present ({})",
            insp.junk_keys.len() + usize::from(insp.has_format_specific_items)
        ));
    }
    for pic in &insp.pictures {
        if pic.mime_mismatch {
            insp.issues.push(format!(
                "Cover #{} MIME mismatch (declared '{}', actual '{}')",
                pic.index + 1,
                pic.declared_mime,
                pic.detected_mime.as_deref().unwrap_or("unknown")
            ));
        }
        if pic.non_front_single {
            insp.issues.push(format!(
                "Single cover has type {} instead of CoverFront",
                pic.pic_type
            ));
        }
    }
    if let (Some(artist), Some(title)) = (insp.artist.as_deref(), insp.title.as_deref()) {
        if let Some(expected) = build_expected_filename(path, artist, title) {
            let current = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if current != expected {
                insp.issues
                    .push(format!("Filename differs from '{expected}'"));
            }
        }
    }

    Ok(insp)
}

/// Builds a safe deterministic `TagPlan` from a `TrackInspection` and user
/// settings.
pub(crate) fn build_deterministic_plan(
    insp: &TrackInspection,
    cfg: &TagCleanerSettings,
) -> TagPlan {
    let mut plan = TagPlan::default();

    let mut eff_title = insp.title.clone();
    let mut eff_artist = insp.artist.clone();

    if let Some(raw_title) = insp.title.as_deref() {
        let (cleaned, extracted_track) = clean_title(raw_title);
        if !cleaned.is_empty() && cleaned != raw_title {
            plan.summary
                .push(format!("Title: '{raw_title}' -> '{cleaned}'"));
            eff_title = Some(cleaned.clone());
            plan.title = Some(cleaned);
        }
        if insp.track_number.is_none() {
            if let Some(tn) = extracted_track {
                plan.track_number = Some(tn);
                plan.summary.push(format!("Track #: {tn}"));
            }
        }
    }

    if let Some(raw_artist) = insp.artist.as_deref() {
        let cleaned = collapse_ws(raw_artist);
        if !cleaned.is_empty() && cleaned != raw_artist {
            plan.summary
                .push(format!("Artist: '{raw_artist}' -> '{cleaned}'"));
            eff_artist = Some(cleaned.clone());
            plan.artist = Some(cleaned);
        }
    }

    if let Some(raw_aa) = insp.album_artist.as_deref() {
        let cleaned = collapse_ws(raw_aa);
        if !cleaned.is_empty() && cleaned != raw_aa {
            plan.summary
                .push(format!("Album Artist: '{raw_aa}' -> '{cleaned}'"));
            plan.album_artist = Some(cleaned);
        }
    }

    if let Some(raw_album) = insp.album.as_deref() {
        let cleaned = collapse_ws(raw_album);
        if !cleaned.is_empty() && cleaned != raw_album {
            plan.summary
                .push(format!("Album: '{raw_album}' -> '{cleaned}'"));
            plan.album = Some(cleaned);
        }
    }

    if let Some(raw_genre) = insp.genre.as_deref() {
        let cleaned = collapse_ws(raw_genre);
        if !cleaned.is_empty() && cleaned != raw_genre {
            plan.summary
                .push(format!("Genre: '{raw_genre}' -> '{cleaned}'"));
            plan.genre = Some(cleaned);
        }
    }

    if let Some(raw_label) = insp.label.as_deref() {
        let cleaned = collapse_ws(raw_label);
        if !cleaned.is_empty() && cleaned != raw_label {
            plan.summary
                .push(format!("Label: '{raw_label}' -> '{cleaned}'"));
            plan.label = Some(cleaned);
        }
    }

    if cfg.cleanup_junk {
        if !insp.junk_keys.is_empty() || insp.has_format_specific_items {
            plan.cleanup_junk = true;
            plan.summary.push("Strip junk/encoder/URL/private tags".to_string());
        }
        if let Some(c) = insp.comment.as_deref() {
            if is_junk_comment(c) {
                plan.comment = Some(None);
                plan.summary.push("Remove junk/scene comment".to_string());
            }
        }
    }

    if insp
        .pictures
        .iter()
        .any(|p| p.mime_mismatch || p.non_front_single)
    {
        plan.fix_cover = true;
        plan.summary
            .push("Normalize embedded cover MIME / CoverFront type".to_string());
    }

    if cfg.rename_files {
        if let (Some(artist), Some(title)) = (eff_artist.as_deref(), eff_title.as_deref()) {
            if let Some(target_name) = build_expected_filename(&insp.path, artist, title) {
                let current_name = insp
                    .path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if current_name != target_name {
                    plan.summary.push(format!("Rename -> '{target_name}'"));
                    plan.new_filename = Some(target_name);
                }
            }
        }
    }

    plan
}

/// Applies a `TagPlan` to `path`, backing up the original file first when
/// `cfg.backup_before_write` is enabled. Never touches the audio stream.
pub(crate) fn apply_plan(
    path: &Path,
    plan: &TagPlan,
    cfg: &TagCleanerSettings,
) -> Result<ApplyOutcome, String> {
    if !plan.has_changes() {
        return Ok(ApplyOutcome {
            final_path: path.to_path_buf(),
            backup_path: None,
            renamed: false,
            changes_applied: 0,
        });
    }

    let backup_path = if cfg.backup_before_write {
        Some(backup_original_file(path)?)
    } else {
        None
    };

    let mut tagged_file = Probe::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .guess_file_type()
        .map_err(|e| format!("guess file type {}: {e}", path.display()))?
        .read()
        .map_err(|e| format!("read tags {}: {e}", path.display()))?;

    let tag = match tagged_file.primary_tag_mut() {
        Some(t) => t,
        None => {
            let tag_type = tagged_file.primary_tag_type();
            tagged_file.insert_tag(Tag::new(tag_type));
            tagged_file
                .primary_tag_mut()
                .ok_or_else(|| "could not create primary tag".to_string())?
        }
    };

    let mut changes = 0usize;

    if let Some(ref v) = plan.title {
        tag.set_title(v.clone());
        changes += 1;
    }
    if let Some(ref v) = plan.artist {
        tag.set_artist(v.clone());
        changes += 1;
    }
    if let Some(ref v) = plan.album_artist {
        tag.insert_text(ItemKey::AlbumArtist, v.clone());
        changes += 1;
    }
    if let Some(ref v) = plan.album {
        tag.set_album(v.clone());
        changes += 1;
    }
    if let Some(ref v) = plan.genre {
        tag.set_genre(v.clone());
        changes += 1;
    }
    if let Some(ref v) = plan.label {
        tag.insert_text(ItemKey::Label, v.clone());
        tag.insert_text(ItemKey::Publisher, v.clone());
        changes += 1;
    }
    if let Some(y) = plan.year {
        tag.set_date(Timestamp {
            year: y,
            ..Default::default()
        });
        changes += 1;
    }
    if let Some(tn) = plan.track_number {
        tag.set_track(tn);
        changes += 1;
    }
    if let Some(ref c) = plan.comment {
        match c {
            Some(text) => tag.set_comment(text.clone()),
            None => tag.remove_comment(),
        }
        changes += 1;
    }
    if let Some(comp) = plan.compilation {
        tag.insert_text(
            ItemKey::FlagCompilation,
            if comp { "1" } else { "0" }.to_string(),
        );
        changes += 1;
    }

    if plan.cleanup_junk {
        let mut seen_singletons: HashSet<ItemKey> = HashSet::new();
        tag.retain(|item: &TagItem| {
            let key = item.key();
            if is_junk_key(key) {
                return false;
            }
            if matches!(key, ItemKey::Bpm | ItemKey::IntegerBpm) {
                if let Some(t) = item.value().text() {
                    let trimmed = t.trim();
                    if trimmed == "0" || trimmed == "0.0" || trimmed == "0.00" {
                        return false;
                    }
                }
            }
            if key == ItemKey::Comment {
                if let Some(t) = item.value().text() {
                    if is_junk_comment(t) {
                        return false;
                    }
                }
            }
            if is_singleton_key(key) && !seen_singletons.insert(key) {
                return false;
            }
            true
        });
        tag.remove_empty();
        changes += 1;
    }

    if plan.fix_cover {
        let single_cover = tag.pictures().len() == 1;
        let fixed: Vec<(usize, Picture)> = tag
            .pictures()
            .iter()
            .enumerate()
            .filter_map(|(idx, pic)| {
                let detected = detect_image_mime(pic.data()).map(MimeType::from_str);
                let target_type = if single_cover {
                    PictureType::CoverFront
                } else {
                    pic.pic_type()
                };
                let mime_differs = detected
                    .as_ref()
                    .is_some_and(|m| pic.mime_type() != Some(m));
                let type_differs = target_type != pic.pic_type();
                if !mime_differs && !type_differs {
                    return None;
                }
                let mime = detected
                    .or_else(|| pic.mime_type().cloned())
                    .unwrap_or(MimeType::Jpeg);
                let mut builder = Picture::unchecked(pic.data().to_vec())
                    .pic_type(target_type)
                    .mime_type(mime);
                if let Some(desc) = pic.description() {
                    builder = builder.description(desc.to_string());
                }
                Some((idx, builder.build()))
            })
            .collect();
        if !fixed.is_empty() {
            for (idx, pic) in fixed {
                tag.set_picture(idx, pic);
            }
            changes += 1;
        }
    }

    if let Some((ref bytes, ref mime_str)) = plan.new_artwork {
        let mime = detect_image_mime(bytes)
            .map(MimeType::from_str)
            .unwrap_or_else(|| MimeType::from_str(mime_str));
        tag.remove_picture_type(PictureType::CoverFront);
        let pic = Picture::unchecked(bytes.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(mime)
            .build();
        tag.push_picture(pic);
        changes += 1;
    }

    // Some files store an ID3v2 comment (or lyrics) language of NUL bytes
    // instead of an ISO-639-2 code. Lofty reads that, but refuses to write it
    // back ("invalid frame language"), so the whole tag write fails and the
    // file stays unchanged after the backup. Replace such a language with
    // "XXX" (unknown) so the tags can be saved.
    sanitize_id3_languages(tag);

    let write_opts = WriteOptions::default();
    tag.save_to_path(path, write_opts)
        .map_err(|e| format!("write tags {}: {e}", path.display()))?;

    let mut final_path = path.to_path_buf();
    let mut renamed = false;

    if let Some(ref new_name) = plan.new_filename {
        let parent = path
            .parent()
            .ok_or_else(|| format!("no parent directory for {}", path.display()))?;
        let candidate = parent.join(new_name);
        if candidate != path {
            if candidate.exists() {
                return Err(format!(
                    "refusing to overwrite existing file: {}",
                    candidate.display()
                ));
            }
            fs::rename(path, &candidate).map_err(|e| {
                format!(
                    "rename {} -> {}: {e}",
                    path.display(),
                    candidate.display()
                )
            })?;
            final_path = candidate;
            renamed = true;
            changes += 1;
        }
    }

    Ok(ApplyOutcome {
        final_path,
        backup_path,
        renamed,
        changes_applied: changes,
    })
}

/// ID3v2 comment and lyrics frames carry a 3-letter language. Replace a
/// language that is not three ASCII letters (for example NUL bytes) with
/// "XXX", which lofty accepts when writing.
fn sanitize_id3_languages(tag: &mut Tag) {
    let mut bad_keys: Vec<ItemKey> = Vec::new();
    for item in tag.items() {
        if item.lang().iter().any(|c| !c.is_ascii_alphabetic()) && !bad_keys.contains(&item.key()) {
            bad_keys.push(item.key());
        }
    }
    for key in bad_keys {
        let items: Vec<TagItem> = tag.take(key).collect();
        for mut item in items {
            if item.lang().iter().any(|c| !c.is_ascii_alphabetic()) {
                item.set_lang(*b"XXX");
            }
            tag.push_unchecked(item);
        }
    }
}

fn backup_original_file(path: &Path) -> Result<PathBuf, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let base = cache_dir().join("tag-backups").join(ts.to_string());
    fs::create_dir_all(&base).map_err(|e| format!("create backup dir: {e}"))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("missing filename for {}", path.display()))?;
    let dest = base.join(name);
    fs::copy(path, &dest).map_err(|e| format!("backup {} -> {}: {e}", path.display(), dest.display()))?;
    Ok(dest)
}

fn cache_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("opendjdecks");
        }
    }
    if let Some(home) = std::env::home_dir() {
        return home.join(".cache").join("opendjdecks");
    }
    od_library::data_dir().join("cache")
}

fn extract_year(tag: &Tag) -> Option<u16> {
    if let Some(d) = tag.date() {
        if (1900..=2100).contains(&d.year) {
            return Some(d.year);
        }
    }
    for key in [ItemKey::Year, ItemKey::RecordingDate, ItemKey::ReleaseDate] {
        if let Some(raw) = tag.get_string(key) {
            if let Some(y) = parse_year_prefix(raw) {
                return Some(y);
            }
        }
    }
    None
}

fn parse_year_prefix(s: &str) -> Option<u16> {
    let trimmed = s.trim();
    if trimmed.len() >= 4 {
        if let Ok(y) = trimmed[..4].parse::<u16>() {
            if (1900..=2100).contains(&y) {
                return Some(y);
            }
        }
    }
    None
}

/// A genre that says nothing useful: blank, a URL or pool domain (e.g.
/// `djpool.co`), a generic placeholder (`Unknown`, `Other`, `N/A`...), or
/// only digits (e.g. an ID3v1 genre number left as text).
pub(crate) fn is_junk_genre(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_lowercase();
    if lower.contains("http") || lower.contains("www.") {
        return true;
    }
    if [".co", ".com", ".net", ".org"]
        .iter()
        .any(|d| lower.contains(d))
    {
        return true;
    }
    if matches!(
        lower.as_str(),
        "unknown" | "other" | "none" | "n/a" | "na" | "misc" | "genre" | "various" | "default"
    ) {
        return true;
    }
    t.chars().all(|c| c.is_ascii_digit())
}

fn is_blank(s: Option<&str>) -> bool {
    s.map(|v| v.trim().is_empty()).unwrap_or(true)
}

fn is_junk_key(key: ItemKey) -> bool {
    matches!(
        key,
        ItemKey::EncodedBy
            | ItemKey::EncoderSoftware
            | ItemKey::EncoderSettings
            | ItemKey::EncodingTime
            | ItemKey::TaggingTime
            | ItemKey::OriginalFileName
            | ItemKey::CommercialInformationUrl
            | ItemKey::CopyrightUrl
            | ItemKey::AudioFileUrl
            | ItemKey::AudioSourceUrl
            | ItemKey::TrackArtistUrl
            | ItemKey::RadioStationUrl
            | ItemKey::PaymentUrl
            | ItemKey::PublisherUrl
    )
}

fn is_singleton_key(key: ItemKey) -> bool {
    matches!(
        key,
        ItemKey::TrackTitle
            | ItemKey::TrackArtist
            | ItemKey::AlbumTitle
            | ItemKey::AlbumArtist
            | ItemKey::Genre
    )
}

fn is_junk_comment(text: &str) -> bool {
    let low = text.trim().to_lowercase();
    if low.is_empty() {
        return true;
    }
    const PATTERNS: &[&str] = &[
        "http://",
        "https://",
        "www.",
        "soulseek",
        "slsk",
        "ripped by",
        "encoded by",
        "downloaded from",
        "visit ",
        "bandcamp.com",
        "beatport.com",
        "traxsource.com",
        "junodownload.com",
        "exact audio copy",
        "0day",
        "mp3db",
        "flac-rip",
    ];
    PATTERNS.iter().any(|p| low.contains(p))
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Cleans a track title: collapses whitespace, strips leading track numbers
/// (e.g. `04 Fever`, `04 - Fever`, `A1. Fever`), and normalizes mix/remix
/// casing (`(KiNK remix)` -> `(KiNK Remix)`).
fn clean_title(raw: &str) -> (String, Option<u32>) {
    let collapsed = collapse_ws(raw);
    let (stripped, track_no) = strip_leading_track_number(&collapsed);
    let normalized = normalize_mix_casing(stripped);
    (normalized, track_no)
}

fn strip_leading_track_number(s: &str) -> (&str, Option<u32>) {
    let bytes = s.as_bytes();
    // Case 1: 1-2 leading digits followed by separator (' ', '.', '-', ')')
    let mut digits = 0usize;
    while digits < bytes.len() && digits < 3 && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if (1..=2).contains(&digits) && digits < bytes.len() {
        let rest = &s[digits..];
        let leading_zero = digits == 2 && bytes[0] == b'0';
        if let Some(after) = strip_track_separator(rest, leading_zero) {
            if !after.is_empty() {
                let num = s[..digits].parse::<u32>().ok().filter(|&n| n > 0 && n <= 99);
                return (after, num);
            }
        }
    }
    // Case 2: Vinyl side prefix like "A1 - Title" or "B2. Title"
    if bytes.len() >= 4
        && matches!(bytes[0], b'A'..=b'D' | b'a'..=b'd')
        && bytes[1].is_ascii_digit()
    {
        if let Some(after) = strip_track_separator(&s[2..], false) {
            if !after.is_empty() {
                return (after, None);
            }
        }
    }
    (s, None)
}

fn strip_track_separator(rest: &str, allow_plain_space: bool) -> Option<&str> {
    let r = rest.trim_start();
    if let Some(after) = r.strip_prefix('.') {
        return Some(after.trim_start());
    }
    if let Some(after) = r.strip_prefix('-') {
        return Some(after.trim_start());
    }
    if let Some(after) = r.strip_prefix(')') {
        return Some(after.trim_start());
    }
    // Plain space separator only for zero-padded prefixes like "04 Fever"
    // followed by a letter, avoiding titles like "24 Hours".
    if allow_plain_space
        && rest.starts_with(' ')
        && r.chars().next().is_some_and(|c| c.is_alphabetic())
    {
        return Some(r);
    }
    None
}

fn normalize_mix_casing(s: &str) -> String {
    // Normalize common mix/remix words inside (...) or [...] segments.
    let mut out = String::with_capacity(s.len());
    let mut in_paren = false;
    let mut buf = String::new();

    for ch in s.chars() {
        match ch {
            '(' | '[' if !in_paren => {
                out.push_str(&buf);
                buf.clear();
                in_paren = true;
                out.push(ch);
            }
            ')' | ']' if in_paren => {
                out.push_str(&normalize_mix_words(&buf));
                buf.clear();
                in_paren = false;
                out.push(ch);
            }
            _ => buf.push(ch),
        }
    }
    if in_paren {
        out.push_str(&normalize_mix_words(&buf));
    } else {
        out.push_str(&buf);
    }
    out
}

fn normalize_mix_words(segment: &str) -> String {
    segment
        .split_whitespace()
        .map(|word| match word.to_lowercase().as_str() {
            "remix" | "rmx" => "Remix",
            "mix" => "Mix",
            "edit" => "Edit",
            "dub" => "Dub",
            "rework" => "Rework",
            "bootleg" => "Bootleg",
            "version" => "Version",
            "instrumental" => "Instrumental",
            "extended" => "Extended",
            "original" => "Original",
            "club" => "Club",
            "radio" => "Radio",
            "vip" => "VIP",
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 2 && &bytes[0..2] == b"BM" {
        return Some("image/bmp");
    }
    None
}

fn build_expected_filename(path: &Path, artist: &str, title: &str) -> Option<String> {
    let ext = path.extension()?.to_str()?;
    let a = sanitize_filename_part(artist);
    let t = sanitize_filename_part(title);
    if a.is_empty() || t.is_empty() {
        return None;
    }
    Some(format!("{a} - {t}.{ext}"))
}

fn sanitize_filename_part(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    collapse_ws(&cleaned).trim_matches('.').trim().to_string()
}
