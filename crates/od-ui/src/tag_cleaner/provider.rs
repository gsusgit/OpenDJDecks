//! AI provider detection (Preferences > Analysis) and optional one-shot
//! metadata disambiguation (custom OpenAI-compatible/Ollama endpoints and
//! local signed-in subscription CLIs).

use crate::settings::TagCleanerSettings;
use crate::tag_cleaner::catalog::CatalogCandidate;
use crate::tag_cleaner::creds::Credentials;
use crate::tag_cleaner::engine::TrackInspection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const USER_AGENT: &str = "OpenDJDecks/1.0 (+https://github.com/gsusgit/OpenDJDecks)";
const AI_HTTP_TIMEOUT_SECS: u64 = 30;

/// Provider IDs in the exact order shown in Preferences > Analysis.
pub(crate) const AI_PROVIDERS: [&str; 6] = [
    "off",
    "openai",
    "claude",
    "opencode",
    "cursor",
    "custom",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderState {
    Ready,
    NeedsSetup,
    Off,
    Error,
}

impl ProviderState {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderState::Ready => "ready",
            ProviderState::NeedsSetup => "needs-setup",
            ProviderState::Off => "off",
            ProviderState::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProviderStatus {
    pub state: ProviderState,
    pub message: String,
    pub detected_cli: Option<String>,
}

/// Structured JSON suggestion returned by the optional AI disambiguation step.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AiTagSuggestion {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub year: Option<u16>,
    pub track_number: Option<u32>,
    pub compilation: Option<bool>,
    pub artwork_url: Option<String>,
    pub confidence: Option<String>,
    pub notes: Option<String>,
}

/// Hint text for the optional Model field in Preferences.
pub(crate) fn model_hint(provider: &str) -> &'static str {
    match provider {
        "openai" => "e.g. gpt-4o-mini (blank = default)",
        "claude" => "e.g. claude-haiku-4-5 (blank = default)",
        "opencode" => "e.g. default (blank = active model)",
        "cursor" => "e.g. auto (blank = default)",
        "custom" => "e.g. llama3.2 or gpt-4o-mini",
        _ => "Optional (not used when AI is off)",
    }
}

/// Checks local availability of the configured AI provider without making
/// any network or billable request.
pub(crate) fn detect_provider_status(
    cfg: &TagCleanerSettings,
    creds: &Credentials,
) -> ProviderStatus {
    match cfg.ai_provider.as_str() {
        "openai" => detect_cli_provider(
            "OpenAI / ChatGPT",
            &["codex", "pi"],
            &[".codex/auth.json", ".pi/agent/auth.json"],
            &["OPENAI_API_KEY"],
            "Sign in with Codex CLI or Pi, or choose Custom / Ollama with an API key.",
        ),
        "claude" => detect_cli_provider(
            "Claude",
            &["claude", "pi"],
            &[
                ".claude/.credentials.json",
                ".claude.json",
                ".pi/agent/auth.json",
            ],
            &["ANTHROPIC_API_KEY"],
            "Sign in with Claude Code CLI or Pi, or choose Custom / Ollama with an API key.",
        ),
        "opencode" => detect_cli_provider(
            "OpenCode Go",
            &["opencode", "pi"],
            &[
                ".local/share/opencode/auth.json",
                ".config/opencode/auth.json",
                ".pi/agent/auth.json",
            ],
            &["OPENCODE_API_KEY"],
            "Install and sign in to OpenCode CLI, or choose Custom / Ollama.",
        ),
        "cursor" => detect_cli_provider(
            "Cursor",
            &["cursor-agent", "agent", "pi"],
            &[
                ".cursor/cli-config.json",
                ".config/cursor/auth.json",
                ".pi/agent/auth.json",
            ],
            &["CURSOR_API_KEY"],
            "Install and sign in to Cursor CLI, or choose Custom / Ollama.",
        ),
        "custom" => detect_custom(cfg, creds),
        _ => ProviderStatus {
            state: ProviderState::Off,
            message: "Off — deterministic rules + MusicBrainz, Cover Art Archive & iTunes active."
                .to_string(),
            detected_cli: None,
        },
    }
}

/// Calls the configured AI provider to disambiguate track metadata and pick
/// the best candidate/artwork using DJ tag hygiene rules.
#[allow(dead_code)]
pub(crate) fn disambiguate_with_ai(
    insp: &TrackInspection,
    candidates: &[CatalogCandidate],
    cfg: &TagCleanerSettings,
    creds: &Credentials,
) -> Result<AiTagSuggestion, String> {
    if cfg.ai_provider == "off" || cfg.ai_provider.is_empty() {
        return Err("AI provider is off".to_string());
    }

    let prompt = build_disambiguation_prompt(insp, candidates);

    let raw_reply = if cfg.ai_provider == "custom" {
        call_custom_openai_compatible(&prompt, cfg, creds)?
    } else {
        let status = detect_provider_status(cfg, creds);
        if status.state != ProviderState::Ready {
            return Err(status.message);
        }
        let bin = status
            .detected_cli
            .ok_or_else(|| "no local CLI detected for selected AI provider".to_string())?;
        call_local_cli(&bin, &prompt, cfg)?
    };

    parse_ai_json(&raw_reply)
}

fn build_disambiguation_prompt(
    insp: &TrackInspection,
    candidates: &[CatalogCandidate],
) -> String {
    let current = json!({
        "filename": insp.path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        "format": insp.format,
        "duration_secs": insp.duration_secs,
        "title": insp.title,
        "artist": insp.artist,
        "album_artist": insp.album_artist,
        "album": insp.album,
        "genre": insp.genre,
        "label": insp.label,
        "year": insp.year,
        "track_number": insp.track_number,
        "has_cover": !insp.pictures.is_empty(),
    });

    let cands_slice: Vec<&CatalogCandidate> = candidates.iter().take(6).collect();
    let cands_json = serde_json::to_string(&cands_slice).unwrap_or_else(|_| "[]".to_string());
    let cur_json = serde_json::to_string(&current).unwrap_or_else(|_| "{}".to_string());

    format!(
        r#"You are a DJ music library metadata cleaner. Return ONLY a single valid JSON object (no markdown, no explanation) with these optional keys: title, artist, album_artist, album, genre, label, year (integer), track_number (integer), compilation (boolean), artwork_url (string), confidence ("high"|"medium"|"low"), notes (short string).
Rules:
1. Never invent track_number unless clearly confirmed by a matching release.
2. Put remixer in title with proper casing e.g. "Track Name (KiNK Remix)" and keep the original artist in artist.
3. For remixes, use the remix release's own year.
4. For compilations, set album_artist="Various Artists" and compilation=true.
5. For electronic/dance music use accurate electronic genres (Electronic, Electro, Tech House, Techno, House, Deep House, Minimal, Breaks, Drum & Bass, Disco, etc.), never Alternative Rock.
6. If has_cover is false, pick the best artwork_url from the provided candidates (never invent URLs).
7. Omit or set null any field you are unsure about; never output empty strings.
Current track: {}
Catalogue candidates: {}"#,
        cur_json, cands_json
    )
}

fn call_custom_openai_compatible(
    prompt: &str,
    cfg: &TagCleanerSettings,
    creds: &Credentials,
) -> Result<String, String> {
    let base = cfg.custom_base_url.trim().trim_end_matches('/');
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err("Custom Base URL must start with http:// or https://".to_string());
    }
    let endpoint = if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    };
    let model = if cfg.ai_model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        cfg.ai_model.trim()
    };

    let payload = json!({
        "model": model,
        "temperature": 0.1,
        "messages": [
            { "role": "system", "content": "Return only a single valid JSON object." },
            { "role": "user", "content": prompt }
        ]
    });

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(AI_HTTP_TIMEOUT_SECS)))
        .build()
        .into();

    let mut req = agent
        .post(&endpoint)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json");
    if creds.has_custom_api_key() {
        req = req.header(
            "Authorization",
            &format!("Bearer {}", creds.custom_api_key.trim()),
        );
    }

    let body = serde_json::to_string(&payload)
        .map_err(|e| format!("serialize custom AI request: {e}"))?;
    let resp = req
        .send(body.as_str())
        .map_err(|e| format!("custom AI request failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        let preview: String = text.trim().chars().take(160).collect();
        return Err(format!("custom AI HTTP {status}: {preview}"));
    }

    let root: Value =
        serde_json::from_str(&text).map_err(|e| format!("custom AI response JSON: {e}"))?;
    root.get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "custom AI response missing choices[0].message.content".to_string())
}

fn call_local_cli(bin: &str, prompt: &str, cfg: &TagCleanerSettings) -> Result<String, String> {
    let model = cfg.ai_model.trim();
    let mut cmd = Command::new(bin);
    match bin {
        "pi" => {
            cmd.args(["-p", "--no-session", "--no-tools"]);
            if !model.is_empty() {
                cmd.args(["--model", model]);
            }
            cmd.arg(prompt);
        }
        "claude" => {
            cmd.arg("-p");
            if !model.is_empty() {
                cmd.args(["--model", model]);
            }
            cmd.arg(prompt);
        }
        "opencode" => {
            cmd.args(["run", "--archived"]);
            if !model.is_empty() {
                cmd.args(["--model", model]);
            }
            cmd.arg(prompt);
        }
        "codex" => {
            cmd.arg("exec");
            if !model.is_empty() {
                cmd.args(["--model", model]);
            }
            cmd.arg(prompt);
        }
        _ => {
            // cursor-agent / agent
            cmd.arg("-p");
            if !model.is_empty() {
                cmd.args(["--model", model]);
            }
            cmd.arg(prompt);
        }
    }

    let out = cmd
        .output()
        .map_err(|e| format!("failed to run `{bin}`: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        let short: String = detail.chars().take(180).collect();
        return Err(format!("`{bin}` exited with error: {short}"));
    }
    if stdout.is_empty() {
        return Err(format!("`{bin}` returned empty output"));
    }
    Ok(stdout)
}

fn parse_ai_json(raw: &str) -> Result<AiTagSuggestion, String> {
    let trimmed = raw.trim();
    // Strip optional markdown code fences.
    let unfenced = if let Some(rest) = trimmed.strip_prefix("```json") {
        rest.trim().trim_end_matches("```").trim()
    } else if let Some(rest) = trimmed.strip_prefix("```") {
        rest.trim().trim_end_matches("```").trim()
    } else {
        trimmed
    };

    if let Ok(parsed) = serde_json::from_str::<AiTagSuggestion>(unfenced) {
        return Ok(parsed);
    }

    // Fallback: extract the outermost JSON object from surrounding prose.
    let start = unfenced
        .find('{')
        .ok_or_else(|| "AI reply did not contain a JSON object".to_string())?;
    let end = unfenced
        .rfind('}')
        .ok_or_else(|| "AI reply had an unclosed JSON object".to_string())?;
    if end < start {
        return Err("AI reply contained malformed JSON bounds".to_string());
    }
    serde_json::from_str::<AiTagSuggestion>(&unfenced[start..=end])
        .map_err(|e| format!("invalid AI JSON suggestion: {e}"))
}

fn detect_cli_provider(
    label: &str,
    bins: &[&str],
    auth_rel_paths: &[&str],
    env_keys: &[&str],
    hint: &str,
) -> ProviderStatus {
    let found_bin = bins.iter().find(|b| find_in_path(b).is_some()).copied();
    let has_env = env_keys
        .iter()
        .any(|k| std::env::var(k).map(|v| !v.trim().is_empty()).unwrap_or(false));
    let has_auth_file = home_dir().is_some_and(|home| {
        auth_rel_paths
            .iter()
            .any(|rel| is_non_empty_file(&home.join(rel)))
    });

    match (found_bin, has_auth_file || has_env) {
        (Some(bin), true) => ProviderStatus {
            state: ProviderState::Ready,
            message: format!("{label} ready (detected local session via `{bin}`)."),
            detected_cli: Some(bin.to_string()),
        },
        (Some(bin), false) => ProviderStatus {
            state: ProviderState::NeedsSetup,
            message: format!("Found `{bin}`, but no local session was detected. {hint}"),
            detected_cli: Some(bin.to_string()),
        },
        (None, true) => ProviderStatus {
            state: ProviderState::NeedsSetup,
            message: format!(
                "Credentials found, but no supported CLI ({}) is on PATH. {hint}",
                bins.join(", ")
            ),
            detected_cli: None,
        },
        (None, false) => ProviderStatus {
            state: ProviderState::NeedsSetup,
            message: format!("{label} not detected on this computer. {hint}"),
            detected_cli: None,
        },
    }
}

fn detect_custom(cfg: &TagCleanerSettings, creds: &Credentials) -> ProviderStatus {
    let url = cfg.custom_base_url.trim();
    if url.is_empty() {
        return ProviderStatus {
            state: ProviderState::NeedsSetup,
            message: "Enter an OpenAI-compatible Base URL (e.g. http://localhost:11434/v1 for Ollama)."
                .to_string(),
            detected_cli: None,
        };
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return ProviderStatus {
            state: ProviderState::Error,
            message: "Base URL must start with http:// or https://.".to_string(),
            detected_cli: None,
        };
    }
    let is_local = url.contains("://localhost")
        || url.contains("://127.0.0.1")
        || url.contains("://[::1]");
    if is_local {
        return ProviderStatus {
            state: ProviderState::Ready,
            message: format!("Local endpoint configured ({url}). API key optional."),
            detected_cli: None,
        };
    }
    if creds.has_custom_api_key() {
        ProviderStatus {
            state: ProviderState::Ready,
            message: format!("Custom endpoint configured ({url}) with saved API key."),
            detected_cli: None,
        }
    } else {
        ProviderStatus {
            state: ProviderState::NeedsSetup,
            message: format!("Endpoint set ({url}), but no API key is saved yet."),
            detected_cli: None,
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

fn is_non_empty_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if is_executable(&cand) {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
