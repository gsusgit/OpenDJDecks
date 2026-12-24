//! Remote GPU stem separation client (e.g. Modal `tools/modal_stems.py`)
//! and private `0600` bearer-token storage.
//!
//! Credentials live in `<data_dir>/stems/remote_credentials.json` with mode
//! `0600` on Unix — never inside `library.sqlite`.

use od_decode::{DecodedAudio, Layout};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const USER_AGENT: &str = "OpenDJDecks/1.0 (+https://github.com/gsusgit/OpenDJDecks)";
const RESPONSE_MAGIC: &[u8; 8] = b"ODST3FLC";
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
const TEST_TIMEOUT_SECS: u64 = 15;
const SEPARATE_TIMEOUT_SECS: u64 = 240;
/// Modal GPU scaledown_window is 45 s; treat the container as warm within 40 s
/// of the last completed remote separation.
const WARM_WINDOW_SECS: u64 = 40;
const COLD_START_MARGIN_SECS: f64 = 14.0;

static LAST_SUCCESS: Mutex<Option<Instant>> = Mutex::new(None);

fn is_container_warm() -> bool {
    let guard = LAST_SUCCESS.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .is_some_and(|t| t.elapsed() < Duration::from_secs(WARM_WINDOW_SECS))
}

fn record_remote_success() {
    let mut guard = LAST_SUCCESS.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Instant::now());
}

/// Converts an integer percentage (0..=100) into a fraction that floors
/// cleanly to the exact percentage in `TrackStems::view`.
pub(crate) fn pct_fraction(pct: u8) -> f32 {
    ((pct.min(100) as f32) + 0.01) / 100.0
}

/// Estimates remote HTTP + GPU separation wall-clock time in seconds.
fn estimate_remote_secs(duration_secs: f64, file_bytes: usize, warm: bool) -> f64 {
    let warm_secs = if duration_secs.is_finite() && duration_secs > 0.0 {
        (duration_secs * 0.06).clamp(8.0, 45.0)
    } else {
        let approx_dur = file_bytes as f64 / 24_000.0;
        (approx_dur * 0.06).clamp(8.0, 45.0)
    };
    let cold_margin = if warm { 0.0 } else { COLD_START_MARGIN_SECS };
    warm_secs + cold_margin
}

/// Background ticker that advances progress in 5 % steps (10 % ..= 85 %)
/// while the blocking HTTP POST waits on the remote GPU, stopping and joining
/// cleanly on completion or error via `finish()` / `Drop`.
struct ProgressTicker {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProgressTicker {
    fn start(estimated_secs: f64, on_progress: Arc<dyn Fn(f32) + Send + Sync>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let est = estimated_secs.max(4.0);
        let handle = std::thread::Builder::new()
            .name("od-stems-remote-ticker".into())
            .spawn(move || {
                let started = Instant::now();
                let mut next_step: u8 = 1; // 1 => 10 %, ..., 15 => 85 %
                while !stop_flag.load(Ordering::Relaxed) && next_step <= 15 {
                    let frac = f64::from(next_step) / 16.0;
                    // Gentle ease-out across the 15 steps up to 85 %.
                    let threshold = est * (1.0 - (1.0 - frac).powf(1.35));
                    if started.elapsed().as_secs_f64() >= threshold {
                        let pct = 5 + next_step * 5;
                        on_progress(pct_fraction(pct));
                        next_step += 1;
                    } else {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            })
            .ok();
        Self { stop, handle }
    }

    fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ProgressTicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Private bearer token kept apart from `Settings` and `library.sqlite`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct RemoteCredentials {
    remote_token: String,
}

/// Location of the private remote stems credentials file.
pub(crate) fn credentials_path() -> PathBuf {
    od_library::data_dir()
        .join("stems")
        .join("remote_credentials.json")
}

/// Loads the saved bearer token, returning an empty string if missing or unreadable.
pub(crate) fn load_token() -> String {
    let p = credentials_path();
    let Ok(raw) = fs::read_to_string(&p) else {
        return String::new();
    };
    serde_json::from_str::<RemoteCredentials>(&raw)
        .map(|c| c.remote_token.trim().to_string())
        .unwrap_or_default()
}

/// Returns true when a non-empty remote bearer token is stored on disk.
pub(crate) fn has_token() -> bool {
    !load_token().is_empty()
}

/// Saves the bearer token atomically with `0600` permissions on Unix.
pub(crate) fn save_token(token: &str) -> Result<(), String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return clear_token();
    }
    let p = credentials_path();
    let dir = p
        .parent()
        .ok_or_else(|| "invalid remote stems credentials path".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("create stems credentials dir: {e}"))?;

    let creds = RemoteCredentials {
        remote_token: trimmed.to_string(),
    };
    let body = serde_json::to_string_pretty(&creds)
        .map_err(|e| format!("serialize remote stems credentials: {e}"))?;

    let tmp = dir.join("remote_credentials.json.tmp");
    write_private_file(&tmp, format!("{body}\n").as_bytes())?;
    fs::rename(&tmp, &p).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("commit remote stems credentials file: {e}")
    })
}

/// Removes the stored remote bearer token file if present.
pub(crate) fn clear_token() -> Result<(), String> {
    let p = credentials_path();
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove remote stems credentials file: {e}")),
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("open credentials file: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("write credentials file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("sync credentials file: {e}"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod credentials file: {e}"))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|e| format!("open credentials file: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("write credentials file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("sync credentials file: {e}"))?;
        Ok(())
    }
}

/// Derives the lightweight GET health URL from a configured separation URL.
///
/// For Modal endpoints (`...-stemseparator-separate....modal.run`), replaces
/// `-stemseparator-separate.` with `-health.` so connectivity checks never
/// spin up a GPU container.
pub(crate) fn derive_health_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.contains("-stemseparator-separate.") && trimmed.contains(".modal.run") {
        return trimmed.replacen("-stemseparator-separate.", "-health.", 1);
    }
    let no_slash = trimmed.trim_end_matches('/');
    if no_slash.ends_with("/health") {
        return no_slash.to_string();
    }
    if let Some(prefix) = no_slash.strip_suffix("/separate") {
        return format!("{prefix}/health");
    }
    format!("{no_slash}/health")
}

/// Tests connectivity and authentication against the remote stems health endpoint.
pub(crate) fn test_connection(url: &str, token: &str) -> Result<String, String> {
    let trimmed_url = url.trim();
    if trimmed_url.is_empty() {
        return Err("Enter a Remote Stems URL first".to_string());
    }
    if !trimmed_url.starts_with("https://") && !trimmed_url.starts_with("http://") {
        return Err("Remote Stems URL must start with https:// or http://".to_string());
    }
    let trimmed_token = token.trim();

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(TEST_TIMEOUT_SECS)))
        .timeout_recv_body(Some(Duration::from_secs(TEST_TIMEOUT_SECS)))
        .build()
        .into();

    let health_url = derive_health_url(trimmed_url);
    let send_get = |target: &str| -> Result<(u16, String), String> {
        let mut req = agent.get(target).header("Accept", "application/json");
        if !trimmed_token.is_empty() {
            req = req.header("Authorization", &format!("Bearer {trimmed_token}"));
        }
        let resp = req
            .call()
            .map_err(|e| format!("connection failed: {e}"))?;
        let status = resp.status().as_u16();
        let body = resp.into_body().read_to_string().unwrap_or_default();
        Ok((status, body))
    };

    let (mut status, mut body) = send_get(&health_url)?;
    // Non-Modal custom servers might serve health on the root URL itself.
    if status == 404 && health_url != trimmed_url {
        let fallback = send_get(trimmed_url)?;
        status = fallback.0;
        body = fallback.1;
    }

    if status == 401 || status == 403 {
        return Err(format!("Unauthorized (HTTP {status}) — check your token"));
    }
    if !(200..300).contains(&status) {
        let preview: String = body.trim().chars().take(120).collect();
        return Err(if preview.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {preview}")
        });
    }

    if let Ok(v) = serde_json::from_str::<Value>(&body) {
        let model = v.get("model").and_then(Value::as_str);
        let gpu = v.get("gpu").and_then(Value::as_str);
        match (model, gpu) {
            (Some(m), Some(g)) if !m.is_empty() && !g.is_empty() => {
                return Ok(format!("Connected ({m} · {g})"));
            }
            (Some(m), _) if !m.is_empty() => {
                return Ok(format!("Connected ({m})"));
            }
            _ => {}
        }
    }
    Ok("Connected".to_string())
}

/// Sends `audio_path` to the remote GPU stems endpoint, decodes the returned
/// `ODST3FLC` bundle, resamples if needed, and aligns each stem frame-for-frame
/// with the local `od_decode` mix so `StemCache::store` matches `attach_cached_stems`.
pub(crate) fn separate_remote_file(
    audio_path: &Path,
    url: &str,
    token: &str,
    on_progress: Arc<dyn Fn(f32) + Send + Sync>,
) -> Result<od_stems::Stems, String> {
    let trimmed_url = url.trim();
    if trimmed_url.is_empty() {
        return Err("Remote Stems URL is empty".to_string());
    }

    // Phase 1 (5 %): read and prepare source audio.
    on_progress(pct_fraction(5));

    // 1. Decode source audio once to learn exact native sample rate & frame count.
    let (native_sr, native_frames) = {
        let audio = od_decode::decode(audio_path, Layout::Stereo)
            .map_err(|e| format!("decode source audio: {e}"))?;
        let sr = audio.sample_rate;
        let frames = audio.frames();
        (sr, frames)
    };
    if native_sr == 0 || native_frames == 0 {
        return Err("source audio is empty or has sample rate 0".to_string());
    }

    // 2. Read raw file bytes and POST to the remote GPU endpoint.
    let raw_bytes = fs::read(audio_path)
        .map_err(|e| format!("read audio file {}: {e}", audio_path.display()))?;
    let duration_secs = native_frames as f64 / f64::from(native_sr);
    let estimated_secs = estimate_remote_secs(duration_secs, raw_bytes.len(), is_container_warm());
    let file_name = audio_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("track.mp3");

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_send_body(Some(Duration::from_secs(60)))
        .timeout_recv_response(Some(Duration::from_secs(SEPARATE_TIMEOUT_SECS)))
        .timeout_recv_body(Some(Duration::from_secs(SEPARATE_TIMEOUT_SECS)))
        .build()
        .into();

    let mut req = agent
        .post(trimmed_url)
        .header("Content-Type", "application/octet-stream")
        .header("X-Filename", file_name);
    let trimmed_token = token.trim();
    if !trimmed_token.is_empty() {
        req = req.header("Authorization", &format!("Bearer {trimmed_token}"));
    }

    // Phase 2 (10 % ..= 85 % in 5 % steps): remote upload + GPU separation + download.
    let ticker = ProgressTicker::start(estimated_secs, Arc::clone(&on_progress));

    let resp = req
        .send(raw_bytes.as_slice())
        .map_err(|e| format!("remote stems request failed: {e}"))?;
    let status = resp.status().as_u16();
    if status == 401 || status == 403 {
        return Err(format!("remote stems unauthorized (HTTP {status})"));
    }
    if !(200..300).contains(&status) {
        let text = resp.into_body().read_to_string().unwrap_or_default();
        let preview: String = text.trim().chars().take(160).collect();
        return Err(if preview.is_empty() {
            format!("remote stems HTTP {status}")
        } else {
            format!("remote stems HTTP {status}: {preview}")
        });
    }

    let payload = resp
        .into_body()
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(|e| format!("read remote stems response: {e}"))?;

    ticker.finish();
    record_remote_success();

    // Phase 3 (90 %): decode the 3 returned FLAC stems and resample/align locally.
    on_progress(pct_fraction(90));

    // 3. Parse ODST3FLC binary payload: magic (8) + sample_rate u32 LE + 3 * (len u32 LE + FLAC).
    if payload.len() < 12 || &payload[..8] != RESPONSE_MAGIC {
        return Err("invalid remote stems response header (expected ODST3FLC)".to_string());
    }
    let remote_sr = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    if remote_sr == 0 {
        return Err("remote stems reported sample rate 0".to_string());
    }

    let mut offset = 12usize;
    let mut decoded_stems: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let names = ["vocals", "drums", "bass"];

    for (idx, name) in names.iter().enumerate() {
        if offset + 4 > payload.len() {
            return Err(format!("truncated remote stems length for {name}"));
        }
        let flac_len = u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ]) as usize;
        offset += 4;
        if flac_len == 0 || offset + flac_len > payload.len() {
            return Err(format!("truncated remote stems FLAC payload for {name}"));
        }
        let flac_slice = &payload[offset..offset + flac_len];
        offset += flac_len;

        let stem_audio = decode_flac_bytes(flac_slice, name)?;
        let stem_sr = if stem_audio.sample_rate > 0 {
            stem_audio.sample_rate
        } else {
            remote_sr
        };
        let stereo = to_stereo_vec(&stem_audio);
        let mut aligned = if stem_sr != native_sr {
            od_engine::dsp::resample::resample_stereo(&stereo, stem_sr, native_sr)
        } else {
            stereo
        };
        aligned.resize(native_frames * 2, 0.0);
        decoded_stems[idx] = aligned;
    }

    let [vocals, drums, bass] = decoded_stems;
    Ok(od_stems::Stems {
        sample_rate: native_sr,
        vocals,
        drums,
        bass,
    })
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn decode_flac_bytes(bytes: &[u8], stem_name: &str) -> Result<DecodedAudio, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = std::env::temp_dir().join(format!(
        "od-remote-stem-{}-{n}-{stem_name}.flac",
        std::process::id()
    ));
    let _guard = TempFileGuard(tmp_path.clone());
    fs::write(&tmp_path, bytes)
        .map_err(|e| format!("write temp FLAC for {stem_name}: {e}"))?;
    od_decode::decode(&tmp_path, Layout::Stereo)
        .map_err(|e| format!("decode remote FLAC for {stem_name}: {e}"))
}

fn to_stereo_vec(audio: &DecodedAudio) -> Vec<f32> {
    match audio.channels {
        2 => audio.samples.clone(),
        1 => audio.samples.iter().flat_map(|&v| [v, v]).collect(),
        n if n > 2 => audio
            .samples
            .chunks_exact(n as usize)
            .flat_map(|f| [f[0], f[1]])
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_modal_health_url() {
        assert_eq!(
            derive_health_url("https://user--opendjdecks-stems-stemseparator-separate.us-east.modal.run"),
            "https://user--opendjdecks-stems-health.us-east.modal.run"
        );
        assert_eq!(
            derive_health_url("https://example.com/api/separate"),
            "https://example.com/api/health"
        );
        assert_eq!(
            derive_health_url("https://example.com/health"),
            "https://example.com/health"
        );
    }

    #[test]
    fn estimates_warm_and_cold_durations() {
        let warm = estimate_remote_secs(240.0, 0, true);
        let cold = estimate_remote_secs(240.0, 0, false);
        assert!((warm - 14.4).abs() < 0.01);
        assert!((cold - (warm + COLD_START_MARGIN_SECS)).abs() < 0.01);
        assert!((estimate_remote_secs(10.0, 0, true) - 8.0).abs() < 0.01);
        assert!((estimate_remote_secs(2000.0, 0, true) - 45.0).abs() < 0.01);
        for pct in (5u8..=95).step_by(5) {
            let floored = (pct_fraction(pct).clamp(0.0, 1.0) * 100.0).floor() as u8;
            assert_eq!(floored, pct);
        }
    }
}

