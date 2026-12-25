//! Free & optional metadata catalogue lookups (Discogs, MusicBrainz + Cover
//! Art Archive, iTunes Search) and safe artwork download via `ureq 3`.

use crate::tag_cleaner::creds::Credentials;
use crate::tag_cleaner::engine::TrackInspection;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

const USER_AGENT: &str = "OpenDJDecks/1.0 (+https://github.com/gsusgit/OpenDJDecks)";
const HTTP_TIMEOUT_SECS: u64 = 8;
const MAX_ARTWORK_BYTES: u64 = 8 * 1024 * 1024;

/// One candidate release/recording returned by a metadata catalogue.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct CatalogCandidate {
    /// `"Discogs"`, `"MusicBrainz"`, or `"iTunes"`.
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub label: String,
    pub year: Option<u16>,
    pub genre: String,
    pub track_number: Option<u32>,
    pub compilation: bool,
    pub artwork_url: Option<String>,
    pub score: f32,
}

fn build_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(timeout_secs)))
        .timeout_recv_response(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

/// Searches Discogs, MusicBrainz, and iTunes for metadata and cover art,
/// ranking candidates by token overlap with the track's existing tags/filename.
pub(crate) fn search_candidates(
    insp: &TrackInspection,
    creds: &Credentials,
) -> Vec<CatalogCandidate> {
    let query = build_search_query(insp);
    if query.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();

    if creds.has_discogs_token() {
        match search_discogs(&query, creds.discogs_token.trim()) {
            Ok(items) => out.extend(items),
            Err(e) => tracing::debug!(error = %e, "discogs lookup failed"),
        }
    }

    match search_musicbrainz(&query) {
        Ok(items) => out.extend(items),
        Err(e) => tracing::debug!(error = %e, "musicbrainz lookup failed"),
    }

    match search_itunes(&query) {
        Ok(items) => out.extend(items),
        Err(e) => tracing::debug!(error = %e, "itunes lookup failed"),
    }

    let ref_tokens = tokenize(&reference_text(insp));
    for cand in &mut out {
        cand.score = score_candidate(cand, &ref_tokens);
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out.truncate(12);
    out
}

/// Queries Discogs database search (requires a personal access token).
pub(crate) fn search_discogs(query: &str, token: &str) -> Result<Vec<CatalogCandidate>, String> {
    let agent = build_agent(HTTP_TIMEOUT_SECS);
    let resp = agent
        .get("https://api.discogs.com/database/search")
        .query("q", query)
        .query("type", "release")
        .query("per_page", "5")
        .header("Authorization", &format!("Discogs token={token}"))
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("discogs request: {e}"))?;

    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(format!("discogs HTTP {status}"));
    }
    let root: Value = serde_json::from_str(&text).map_err(|e| format!("discogs json: {e}"))?;
    let Some(results) = root.get("results").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for item in results {
        let full_title = item.get("title").and_then(Value::as_str).unwrap_or("").trim();
        if full_title.is_empty() {
            continue;
        }
        let (artist, release_title) = split_artist_title(full_title);
        let label = first_str_in_array(item.get("label")).unwrap_or_default();
        let genre = first_str_in_array(item.get("style"))
            .or_else(|| first_str_in_array(item.get("genre")))
            .unwrap_or_default();
        let year = parse_json_year(item.get("year"));
        let artwork_url = item
            .get("cover_image")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty() && !u.contains("spacer.gif"))
            .map(str::to_string);
        let compilation = artist.eq_ignore_ascii_case("Various")
            || artist.eq_ignore_ascii_case("Various Artists");
        let album_artist = if compilation {
            "Various Artists".to_string()
        } else {
            artist.clone()
        };

        out.push(CatalogCandidate {
            source: "Discogs".to_string(),
            title: release_title.clone(),
            artist,
            album: release_title,
            album_artist,
            label,
            year,
            genre,
            track_number: None,
            compilation,
            artwork_url,
            score: 0.0,
        });
    }
    Ok(out)
}

/// Queries MusicBrainz recording search and builds Cover Art Archive URLs.
pub(crate) fn search_musicbrainz(query: &str) -> Result<Vec<CatalogCandidate>, String> {
    let agent = build_agent(HTTP_TIMEOUT_SECS);
    let resp = agent
        .get("https://musicbrainz.org/ws/2/recording/")
        .query("query", query)
        .query("fmt", "json")
        .query("limit", "5")
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("musicbrainz request: {e}"))?;

    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(format!("musicbrainz HTTP {status}"));
    }
    let root: Value =
        serde_json::from_str(&text).map_err(|e| format!("musicbrainz json: {e}"))?;
    let Some(recordings) = root.get("recordings").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for rec in recordings {
        let title = rec.get("title").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let artist = join_mb_artists(rec.get("artist-credit"));
        let first_rel = rec
            .get("releases")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first());

        let album = first_rel
            .and_then(|r| r.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let year = first_rel
            .and_then(|r| parse_json_year(r.get("date")))
            .or_else(|| parse_json_year(rec.get("first-release-date")));
        let artwork_url = first_rel
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(|id| format!("https://coverartarchive.org/release/{id}/front-500"));
        let compilation = first_rel
            .and_then(|r| r.get("release-group"))
            .and_then(|rg| rg.get("secondary-types"))
            .and_then(Value::as_array)
            .is_some_and(|types| {
                types
                    .iter()
                    .any(|t| t.as_str().is_some_and(|s| s.eq_ignore_ascii_case("Compilation")))
            });
        let album_artist = if compilation {
            "Various Artists".to_string()
        } else {
            artist.clone()
        };

        out.push(CatalogCandidate {
            source: "MusicBrainz".to_string(),
            title: title.to_string(),
            artist,
            album,
            album_artist,
            label: String::new(),
            year,
            genre: mb_genre(rec, first_rel),
            track_number: None,
            compilation,
            artwork_url,
            score: 0.0,
        });
    }
    Ok(out)
}

/// Genre from MusicBrainz tags on the recording, else on its first
/// release's release group: the highest-count tag that is not junk,
/// title-cased. Empty when there are no usable tags.
fn mb_genre(rec: &Value, first_rel: Option<&Value>) -> String {
    let rg_tags = first_rel
        .and_then(|r| r.get("release-group"))
        .and_then(|rg| rg.get("tags"));
    for tags in [rec.get("tags"), rg_tags].into_iter().flatten() {
        let Some(arr) = tags.as_array() else {
            continue;
        };
        let mut sorted: Vec<(i64, &str)> = arr
            .iter()
            .filter_map(|t| {
                let name = t.get("name").and_then(Value::as_str)?.trim();
                let count = t.get("count").and_then(Value::as_i64).unwrap_or(0);
                Some((count, name))
            })
            .collect();
        sorted.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, name)) = sorted
            .into_iter()
            .find(|(_, n)| !crate::tag_cleaner::engine::is_junk_genre(n))
        {
            return title_case(name);
        }
    }
    String::new()
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(f) => {
                    let rest = chars.as_str();
                    let rest = if rest.chars().all(|c| !c.is_lowercase()) {
                        rest.to_lowercase()
                    } else {
                        rest.to_string()
                    };
                    f.to_uppercase().collect::<String>() + &rest
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Queries the public iTunes Search API (no API key required).
pub(crate) fn search_itunes(query: &str) -> Result<Vec<CatalogCandidate>, String> {
    let agent = build_agent(HTTP_TIMEOUT_SECS);
    let resp = agent
        .get("https://itunes.apple.com/search")
        .query("term", query)
        .query("entity", "song")
        .query("limit", "5")
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("itunes request: {e}"))?;

    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(format!("itunes HTTP {status}"));
    }
    let root: Value = serde_json::from_str(&text).map_err(|e| format!("itunes json: {e}"))?;
    let Some(results) = root.get("results").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for item in results {
        let title = item
            .get("trackName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let artist = item
            .get("artistName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if title.is_empty() && artist.is_empty() {
            continue;
        }
        let album = item
            .get("collectionName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let year = parse_json_year(item.get("releaseDate"));
        let genre = item
            .get("primaryGenreName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let track_number = item
            .get("trackNumber")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0 && n <= 200);
        let artwork_url = item
            .get("artworkUrl100")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .map(|u| u.replace("100x100bb", "600x600bb"));

        out.push(CatalogCandidate {
            source: "iTunes".to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album,
            album_artist: artist.to_string(),
            label: String::new(),
            year,
            genre,
            track_number,
            compilation: false,
            artwork_url,
            score: 0.0,
        });
    }
    Ok(out)
}

/// Downloads cover artwork with an 8 MiB safety cap and validates its real
/// magic bytes. Converts WebP images to JPEG via `ffmpeg` when available.
pub(crate) fn download_artwork(url: &str) -> Result<(Vec<u8>, String), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("invalid artwork URL".to_string());
    }

    let agent = build_agent(HTTP_TIMEOUT_SECS);
    let resp = agent
        .get(trimmed)
        .header("Accept", "image/jpeg,image/png,image/webp,*/*")
        .call()
        .map_err(|e| format!("artwork download: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("artwork HTTP {status}"));
    }

    let bytes = resp
        .into_body()
        .with_config()
        .limit(MAX_ARTWORK_BYTES)
        .read_to_vec()
        .map_err(|e| format!("read artwork body: {e}"))?;

    if bytes.len() < 16 {
        return Err("artwork response too small".to_string());
    }

    if bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Ok((bytes, "image/jpeg".to_string()));
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Ok((bytes, "image/png".to_string()));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let jpg = webp_bytes_to_jpeg(&bytes)?;
        return Ok((jpg, "image/jpeg".to_string()));
    }

    Err("downloaded artwork is not a supported JPEG, PNG or WebP image".to_string())
}

fn webp_bytes_to_jpeg(webp: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "webp_pipe",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg not available for WebP conversion: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(webp);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("ffmpeg wait: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("WebP conversion failed: {}", err.trim()));
    }
    Ok(out.stdout)
}

fn build_search_query(insp: &TrackInspection) -> String {
    let artist = insp.artist.as_deref().unwrap_or("").trim();
    let title = insp.title.as_deref().unwrap_or("").trim();
    if !artist.is_empty() && !title.is_empty() {
        return format!("{artist} {title}");
    }
    if !title.is_empty() {
        return title.to_string();
    }
    if !artist.is_empty() {
        return artist.to_string();
    }
    insp.path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_stem_for_query)
        .unwrap_or_default()
}

fn sanitize_stem_for_query(stem: &str) -> String {
    stem.replace(['_', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn reference_text(insp: &TrackInspection) -> String {
    let mut parts = Vec::new();
    if let Some(a) = insp.artist.as_deref() {
        parts.push(a.to_string());
    }
    if let Some(t) = insp.title.as_deref() {
        parts.push(t.to_string());
    }
    if let Some(stem) = insp.path.file_stem().and_then(|s| s.to_str()) {
        parts.push(sanitize_stem_for_query(stem));
    }
    parts.join(" ")
}

fn tokenize(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2)
        .map(str::to_string)
        .collect()
}

fn score_candidate(cand: &CatalogCandidate, ref_tokens: &HashSet<String>) -> f32 {
    if ref_tokens.is_empty() {
        return 0.0;
    }
    let cand_tokens = tokenize(&format!("{} {} {}", cand.artist, cand.title, cand.album));
    if cand_tokens.is_empty() {
        return 0.0;
    }
    let hits = ref_tokens.intersection(&cand_tokens).count() as f32;
    let denom = (ref_tokens.len().min(cand_tokens.len()).max(1)) as f32;
    let mut score = (hits / denom).min(1.0);
    if cand.artwork_url.is_some() {
        score += 0.04;
    }
    if cand.year.is_some() {
        score += 0.03;
    }
    if !cand.label.is_empty() {
        score += 0.03;
    }
    score
}

fn split_artist_title(full: &str) -> (String, String) {
    if let Some((a, t)) = full.split_once(" - ") {
        (a.trim().to_string(), t.trim().to_string())
    } else {
        (String::new(), full.trim().to_string())
    }
}

fn first_str_in_array(val: Option<&Value>) -> Option<String> {
    val?.as_array()?
        .first()?
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_json_year(val: Option<&Value>) -> Option<u16> {
    let v = val?;
    if let Some(n) = v.as_u64() {
        if (1900..=2100).contains(&n) {
            return Some(n as u16);
        }
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.len() >= 4 {
            if let Ok(y) = t[..4].parse::<u16>() {
                if (1900..=2100).contains(&y) {
                    return Some(y);
                }
            }
        }
    }
    None
}

fn join_mb_artists(val: Option<&Value>) -> String {
    let Some(arr) = val.and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = String::new();
    for entry in arr {
        if let Some(name) = entry
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| entry.get("artist").and_then(|a| a.get("name")).and_then(Value::as_str))
        {
            out.push_str(name);
            if let Some(jp) = entry.get("joinphrase").and_then(Value::as_str) {
                out.push_str(jp);
            }
        }
    }
    out.trim().to_string()
}
