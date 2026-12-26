//! Persisted settings (the Preferences window). Stored as JSON in the
//! library meta (`settings`), the keymap overrides as TOML (`keymap`). The
//! library location itself lives outside the library, in `config.toml` in
//! the data directory. Command-line flags override settings for one run
//! without changing what is stored.

use od_core::KeyNotation;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const META_SETTINGS: &str = "settings";
pub const META_KEYMAP: &str = "keymap";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub audio: AudioSettings,
    pub view: ViewSettings,
    pub analysis: AnalysisSettings,
    pub controller: ControllerSettings,
    pub recording: RecordingSettings,
    pub advanced: AdvancedSettings,
    pub update: UpdateSettings,
    pub perform: PerformSettings,
    pub browser: BrowserSettings,
    /// Deck defaults applied when audio starts (Preferences > Controller).
    pub deck: DeckSettings,
    /// Mixer behaviour (Preferences > Controller > Mixer).
    pub mixer: MixerSettings,
    pub devices: DeviceSyncSettings,
    /// [29] The queue's auto-play mix and the dead-air warning.
    pub queue: QueueSettings,
    /// Soulseek through the local soulseek-rs daemon.
    pub soulseek: SoulseekSettings,
    /// Beatport: the catalogue's account. Only the token is kept.
    pub beatport: BeatportSettings,
    /// Spotify: the Client ID of his own app. The session is kept apart, in
    /// a private file (never in the library).
    pub spotify: SpotifySettings,
    /// Automated tag cleaner: metadata hygiene, artwork lookup, and optional
    /// AI provider. Secrets (Discogs token, custom API key) live in a private
    /// 0600 file, never in the library.
    pub tag_cleaner: TagCleanerSettings,
}

/// The queue in Perform ([29]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueueSettings {
    /// Auto-play mix length in beats (0 = a cut at the end of the track).
    pub mix_beats: u32,
    /// Seconds before the music runs out that the dead-air warning shows.
    pub warn_secs: u32,
}

impl Default for QueueSettings {
    fn default() -> Self {
        Self { mix_beats: 16, warn_secs: 30 }
    }
}

/// Soulseek: the local soulseek-rs daemon. The account belongs to the
/// daemon (one Soulseek login per machine), so only its socket is configured
/// here; downloads land where the app asks (or where the daemon does).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoulseekSettings {
    /// The daemon's control socket; empty = the one soulseek-rs uses.
    pub socket: String,
    /// Where downloads land; empty = the daemon's own folder.
    pub download_dir: String,
    /// Start `soulseek-rs daemon` with the app when it is not running.
    pub auto_start: bool,
    /// Recent search queries, newest first (at most [`SOULSEEK_HISTORY`]).
    pub recent_searches: Vec<String>,
}

/// How many Soulseek searches the page keeps to reuse.
pub const SOULSEEK_HISTORY: usize = 20;

impl Default for SoulseekSettings {
    fn default() -> Self {
        Self {
            socket: String::new(),
            download_dir: String::new(),
            auto_start: true,
            recent_searches: Vec::new(),
        }
    }
}

/// Puts `query` at the front of the Soulseek history: trimmed, unique, newest
/// first, and never longer than [`SOULSEEK_HISTORY`]. Empty queries are ignored.
pub fn remember_soulseek_search(history: &mut Vec<String>, query: &str) {
    let q = query.trim();
    if q.is_empty() {
        return;
    }
    history.retain(|s| s != q);
    history.insert(0, q.to_string());
    history.truncate(SOULSEEK_HISTORY);
}

/// Trims, drops blanks and duplicates, and caps the stored Soulseek history.
/// The stored order (newest first) is kept.
pub fn clean_soulseek_history(history: &mut Vec<String>) {
    let mut clean = Vec::new();
    for q in history.iter() {
        let t = q.trim();
        if t.is_empty() || clean.iter().any(|s| s == t) {
            continue;
        }
        clean.push(t.to_string());
        if clean.len() == SOULSEEK_HISTORY {
            break;
        }
    }
    *history = clean;
}

/// Beatport: the catalogue account. The password is used once, to sign in,
/// and never stored; what is kept is the token that renews the session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeatportSettings {
    /// The application identifier the requests declare; empty = the one the
    /// app ships with.
    pub client_id: String,
    /// The refresh token. The access token lives in memory only.
    pub refresh_token: String,
    /// The account the token belongs to, for the line in Preferences.
    pub account: String,
}

/// Spotify: only the Client ID of the DJ's app in Spotify's developer
/// dashboard. The tokens live in `spotify/credentials.json` in the data folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpotifySettings {
    pub client_id: String,
}

/// Automated tag cleaner preferences (AI & TAGS page).
///
/// Secrets (Discogs token, custom API key) are stored separately in
/// `<data_dir>/tag_cleaner/credentials.json` with `0600` permissions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TagCleanerSettings {
    /// `"off"` | `"openai"` | `"claude"` | `"opencode"` | `"cursor"` | `"custom"`.
    pub ai_provider: String,
    /// Optional model override (blank uses the provider's default).
    pub ai_model: String,
    /// OpenAI-compatible base URL when `ai_provider == "custom"` (e.g. Ollama).
    pub custom_base_url: String,
    /// Strip junk/encoder/URL/scene frames and normalize formatting.
    pub cleanup_junk: bool,
    /// Fetch missing artwork from Cover Art Archive / iTunes / Discogs.
    pub fetch_artwork: bool,
    /// Rename files on disk to `Artist - Title.<ext>` (off by default).
    pub rename_files: bool,
    /// Copy original audio files into the backup cache before writing tags.
    pub backup_before_write: bool,
}

impl Default for TagCleanerSettings {
    fn default() -> Self {
        Self {
            ai_provider: "off".into(),
            ai_model: String::new(),
            custom_base_url: String::new(),
            cleanup_junk: true,
            fetch_artwork: true,
            rename_files: false,
            backup_before_write: true,
        }
    }
}

/// "Sync all sticks" (Devices).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSyncSettings {
    /// Eject each stick as soon as its own sync has finished.
    pub eject_when_done: bool,
}

/// Deck defaults: sent to every deck when the engine starts and when they
/// change (`preferences::deck_defaults`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeckSettings {
    /// Tempo fader range: "six", "eight", "ten", "sixteen" or "wide".
    pub tempo_range: String,
    /// Quantize on at start.
    pub quantize: bool,
    /// Jog wheel: "vinyl" (touch holds and scratches) or "bend".
    pub jog_mode: String,
    /// Auto cue: a loaded track waits at its first sound / first memory cue.
    pub auto_cue: bool,
    /// SYNC matches "beat" (tempo and phase) or "tempo" only.
    pub sync_mode: String,
    /// Each deck's switches as the DJ last left them (decks 1–4): master
    /// tempo and the tempo range survive track loads and restarts. Recorded
    /// from the engine (`engine::remember_deck_switches`), whatever switched
    /// them (screen, keys, controller).
    pub decks: Vec<DeckMemory>,
}

/// The remembered switches of one deck.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeckMemory {
    pub master_tempo: bool,
    /// Tempo range ("six" … "wide"); empty = the default range above.
    pub tempo_range: String,
}

impl Default for DeckMemory {
    fn default() -> Self {
        Self { master_tempo: false, tempo_range: String::new() }
    }
}

impl Default for DeckSettings {
    fn default() -> Self {
        Self {
            tempo_range: "ten".into(),
            quantize: true,
            jog_mode: "vinyl".into(),
            auto_cue: true,
            sync_mode: "beat".into(),
            decks: vec![DeckMemory::default(); 4],
        }
    }
}

/// Mixer behaviour: EQ type, curves and auto gain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixerSettings {
    /// "isolator" (full kill) or "classic" (−26 dB shelf EQ).
    pub eq_mode: String,
    /// Channel fader curve: "linear", "smooth" or "sharp".
    pub fader_curve: String,
    /// Crossfader curve: "constant_power", "linear" or "cut".
    pub crossfader_curve: String,
    /// Level every track by its analysed loudness.
    pub auto_gain: bool,
    /// Per-channel state that must survive a restart (UI-09): the crossfader
    /// side, the Channel FX (the filter is one of them) and its amount.
    pub channels: Vec<ChannelMemory>,
    /// The setup of the tempo FX units (UI-08), including their multi slots.
    /// Whether a unit is switched **on** is deliberately not kept: nothing
    /// should come up already effecting the sound.
    pub units: Vec<UnitMemory>,
}

/// One mixer channel remembered between runs (UI-09).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelMemory {
    /// Crossfader side: `"a"`, `"b"` or `"thru"`.
    pub xf: String,
    /// Channel FX name (`fx::channel_fx_kind` reads it back).
    pub channel_fx: String,
    pub channel_fx_amount: f32,
}

/// One tempo FX unit remembered between runs (UI-08).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnitMemory {
    /// FX name (`fx::kind_from_name` reads it back).
    pub kind: String,
    pub level: f32,
    pub beats: f32,
    pub param: f32,
    /// `fx::target_number`: master, a channel, the sampler or a stem part.
    pub target: i32,
    /// Multi mode: three effects in a chain.
    pub multi: bool,
    /// Slots 1 and 2 of a unit in multi mode (slot 0 is the unit itself).
    pub slots: Vec<UnitMemory>,
}

impl Default for MixerSettings {
    fn default() -> Self {
        Self {
            eq_mode: "isolator".into(),
            fader_curve: "smooth".into(),
            crossfader_curve: "constant_power".into(),
            auto_gain: true,
            channels: Vec::new(),
            units: Vec::new(),
        }
    }
}

pub const TEMPO_RANGES: [&str; 5] = ["six", "eight", "ten", "sixteen", "wide"];
pub const JOG_MODES: [&str; 2] = ["vinyl", "bend"];
pub const SYNC_MODES: [&str; 3] = ["beat", "tempo", "phrase"];
pub const EQ_MODES: [&str; 2] = ["isolator", "classic"];
pub const FADER_CURVES: [&str; 3] = ["linear", "smooth", "sharp"];
pub const CROSSFADER_CURVES: [&str; 3] = ["constant_power", "linear", "cut"];
/// Track table text sizes (px) and row heights (px) of Preferences > View.
pub const FONT_SIZES: [u32; 4] = [12, 14, 16, 18];
pub const LINE_SPACINGS: [&str; 3] = ["compact", "normal", "roomy"];
/// Colours offered for the waveform bands (Preferences > View).
pub const WAVEFORM_SWATCHES: [&str; 12] = [
    "#8B6CFF", "#C678F2", "#EF5A8C", "#EF5A5A", "#F39047", "#F5CE4A", "#82D16B", "#2FC4B2",
    "#4FB8F0", "#2F6FF2", "#E6E0D2", "#FFFFFF",
];

/// Seconds across the Prepare player's zoomed waveform (Preferences > View).
pub const ZOOM_SPANS: [f32; 4] = [4.0, 8.0, 16.0, 32.0];
/// Recording gain steps (dB) of Preferences > Recording.
pub const REC_GAINS: [f32; 7] = [-12.0, -6.0, -3.0, 0.0, 3.0, 6.0, 12.0];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Output device name; empty = automatic (the controller's interface,
    /// else the system default).
    pub device: String,
    /// Buffer size in frames; 0 = automatic (128, 256 in Lite and low-CPU mode).
    pub buffer: u32,
    /// Sample rate in Hz; 0 = the device's default.
    pub sample_rate: u32,
    /// "auto" (channels 3/4 when the device has them), "12", "34", "56",
    /// "78" or "off".
    pub headphones: String,
    /// [67] Outputs of the master: "12" (default), "34", "56", "78" or "off".
    pub master: String,
    /// Headphones on their own device (name; empty = the output device).
    pub cue_device: String,
    /// One stereo output for both: the cue in mono on the left, the master
    /// in mono on the right of outputs 1/2 (split cue).
    pub split_one: bool,
    /// "internal" or "external" (each deck to its own pair, the mixer
    /// bypassed).
    pub mixer: String,
    /// Each deck's pair with an external mixer ("off", "12", "34", "56",
    /// "78"), decks 1–4.
    pub deck_outputs: Vec<String>,
    /// MIDI output port for the clock; empty = off.
    pub clock_out: String,
}

/// What the gig preset replaced, restored when it is switched off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GigRestore {
    pub high_contrast: bool,
    pub colorblind_safe: bool,
    pub scale: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// "" = from the system, "en", "de" or "es".
    pub language: String,
    /// "camelot", "openkey" or "musical".
    pub key_notation: String,
    /// UI scale factor (0.75–2.0).
    pub scale: f32,
    pub colorblind_safe: bool,
    pub high_contrast: bool,
    /// The gig preset is on: high contrast, colour-blind palette and a larger
    /// interface; holds the values to go back to when it is switched off.
    pub gig_restore: Option<GigRestore>,
    pub reduced_motion: bool,
    /// "dark", "light" or "system" (follow the OS appearance).
    pub appearance: String,
    /// Built-in palette: "default", "tokyo-night", "nord", "gruvbox",
    /// "catppuccin", "solarized", "darcula", "monokai", "one-dark",
    /// "kanagawa", "everforest" or "ristretto". Appearance picks the dark
    /// or light variant. "system" follows the desktop's own theme (Omarchy's
    /// active palette, including its light or dark mode).
    pub theme: String,
    /// "3band", "mono" or "rgb".
    pub waveform: String,
    /// Colours of the three bands as `#RRGGBB`; empty keeps the palette's.
    pub waveform_low: String,
    pub waveform_mid: String,
    pub waveform_high: String,
    /// Phrases on the enlarged (zoomed) waveforms: a colour strip along
    /// the bottom.
    pub phrases: bool,
    /// The phrase bar under the overviews (decks and the Prepare player).
    pub phrases_overview: bool,
    /// Phrase types on the phrase bar: "names" (labelled colour blocks) or
    /// "colors" (colour only).
    pub phrase_types: String,
    /// Bar counter on decks: "to-phrase" (bars left in the phrase, the
    /// default), "to-memory-cue" (bars left to the next memory cue) or "up".
    pub bar_counter: String,
    /// Remaining time on the decks: "track" (time left in the file),
    /// "tempo" (real time left at the current tempo, the default) or "both"
    /// (real time, the track time small beside it).
    pub deck_time: String,
    /// First-start guide: "" = not decided yet, "active" or "off".
    pub first_start: String,
    /// Seconds across the zoomed waveform at start (Prepare player; the
    /// decks start at the matching zoom).
    pub zoom_span: f32,
    /// Last zoom of the deck waveforms (`decks.zoom`, 1 = 8 s across),
    /// saved when the zoom is changed on the waveforms. `None` until the
    /// user changes it: the decks then start at `zoom_span`.
    #[serde(default)]
    pub deck_zoom: Option<f64>,
    /// Last zoom step of the Prepare player's enlarged waveform
    /// (0 = `zoom_span`, +1 = twice the detail).
    #[serde(default)]
    pub player_zoom: i32,
    /// Hover help on controls (what it does and its shortcut).
    pub tooltips: bool,
    /// Club mode: the other deck's beat of the bar, greyed, under each
    /// player's beat boxes (to line the bars up by eye).
    pub club_other_beat: bool,
    /// Perform: the incoming track drawn over the playing waveform.
    pub incoming_overlay: bool,
    /// The calm waveform: a crisp playhead, faint beat lines and softer
    /// band colours (off by default).
    pub calm_waveform: bool,
    /// The touch layout: every control at least 44 px (decks, mixer, pads,
    /// FX, browser, lighting). Off by default; offered once a touch arrives.
    pub touch_layout: bool,
    /// The touch layout was offered and answered (not offered again).
    pub touch_offered: bool,
    /// Low-CPU mode (roadmap [68], `crate::low_cpu`): fewer redraws, no
    /// decorative motion, a larger automatic audio buffer. Always on in the
    /// Lite profile (Raspberry Pi).
    pub low_cpu: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnalysisSettings {
    pub bpm_min: u32,
    pub bpm_max: u32,
    pub detect_key: bool,
    pub detect_phrases: bool,
    /// Analyse new tracks automatically; otherwise only on request.
    pub auto_analyse: bool,
    /// Analysed tracks without cues get cues placed like the user's other
    /// tracks (learned pattern, `od_library::autocue`). Off by default.
    pub auto_cues: bool,
    /// Stem separation engine: `"local"` (on-device CPU ONNX) or `"remote"`
    /// (remote GPU endpoint such as Modal). Defaults to `"local"`.
    pub stems_backend: String,
    /// Optional remote GPU stem-separation endpoint URL (e.g. Modal).
    /// Kept intact when switching back to `"local"`.
    pub stems_remote_url: String,
}

impl AnalysisSettings {
    /// True when the user chose the remote GPU stems backend.
    pub fn remote_stems_selected(&self) -> bool {
        self.stems_backend.eq_ignore_ascii_case("remote")
    }

    /// True when remote GPU stems are selected and a non-empty URL is set.
    pub fn uses_remote_stems(&self) -> bool {
        self.remote_stems_selected() && !self.stems_remote_url.trim().is_empty()
    }
}

/// The player preferences sticks carry, as the JSON the Club player USB
/// sync reads (`od_devices::club_usb::StickPlayerSettings`).
pub(crate) fn stick_player_settings(s: &Settings) -> String {
    let p = od_devices::club_usb::StickPlayerSettings {
        quantize: s.deck.quantize,
        auto_cue: s.deck.auto_cue,
        master_tempo: false,
        tempo_range: s.deck.tempo_range.clone(),
        jog_vinyl: s.deck.jog_mode != "bend",
        language: s.language(),
    };
    serde_json::to_string(&p).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ControllerSettings {
    /// An extra mapping file loaded with the built-in ones.
    pub mapping_file: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    /// "wav", "flac" or "wav+mp3".
    pub format: String,
    /// Empty = ~/Music/OpenDJDecks Recordings.
    pub folder: String,
    /// Split into one file per track when the recording stops.
    pub auto_split: bool,
    /// Start recording when sound starts after silence.
    pub silence_start: bool,
    /// Stop recording after this long silence (with automatic start).
    pub silence_stop: bool,
    /// File name pattern: `{date}` (2026-11-07), `{time}` (21-30-00),
    /// `{n}` (number of the recording that day); empty = "Mix {date} {time}".
    pub name_pattern: String,
    /// Recording level in dB (−12 … +12).
    pub gain_db: f32,
    /// Record the microphone on its own track as well ([27]).
    pub voice: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    /// Back up the library at every start.
    pub backup_on_start: bool,
}

/// Perform view state that persists: which panels are open and the Colour
/// FX the mixer's CH FX knobs drive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformSettings {
    /// Tempo FX panel above the waveforms (top bar FX toggle).
    pub fx_panel: bool,
    /// Sampler panel under the decks (top bar SAMPLER toggle).
    pub sampler_panel: bool,
    /// Channel FX of the CH FX knobs: "filter", "echo", "noise", "space",
    /// "crush", "pitch", "dub_echo", "sweep" or "smart".
    pub channel_fx: String,
    /// The four Channel FX of controller slots 1–4, same names as
    /// [`Self::channel_fx`].
    pub channel_fx_slots: Vec<String>,
    /// Last Channel FX slot, 1–4. FILTER returns to this slot.
    pub channel_fx_slot: u8,
    /// Mixer column between the decks (top bar MIXER toggle).
    pub mixer_panel: bool,
    /// Recording section / bar (top bar REC toggle).
    pub rec_panel: bool,
    /// Mix Preview panel above the waveforms (top bar MIX PREVIEW toggle).
    pub mix_preview_panel: bool,
    /// Deck layout (roadmap [6]): "simple", "standard" or "full".
    pub layout: String,
    /// Groups hidden on top of the layout: "pads", "loops", "stems", "fx",
    /// "phase", "setup" (the mixer column is `mixer_panel`).
    pub hidden: Vec<String>,
    /// Saved layouts, in the order they were saved.
    pub saved_layouts: Vec<SavedLayout>,
    /// The saved layout in use ("" none, or changed since it was applied).
    pub saved_current: String,
    /// LOCK blocks loading onto a deck that is playing.
    pub lock_load: bool,
    /// LOCK blocks deleting lists, tracks, cues and sticks.
    pub lock_delete: bool,
    /// LOCK blocks beatgrid edits.
    pub lock_grid: bool,
}

/// A named deck layout: the layout, the hidden groups and the panels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedLayout {
    pub name: String,
    pub layout: String,
    pub hidden: Vec<String>,
    pub mixer_panel: bool,
    pub fx_panel: bool,
}

impl Default for SavedLayout {
    fn default() -> Self {
        Self {
            name: String::new(),
            layout: "standard".into(),
            hidden: Vec::new(),
            mixer_panel: true,
            fx_panel: false,
        }
    }
}

impl Default for PerformSettings {
    fn default() -> Self {
        Self {
            fx_panel: false,
            sampler_panel: false,
            channel_fx: "filter".into(),
            channel_fx_slots: CHANNEL_FX_SLOTS.iter().map(|s| (*s).to_string()).collect(),
            channel_fx_slot: 1,
            mixer_panel: true,
            rec_panel: true,
            mix_preview_panel: false,
            layout: "standard".into(),
            hidden: Vec::new(),
            saved_layouts: Vec::new(),
            saved_current: String::new(),
            lock_load: true,
            lock_delete: false,
            lock_grid: false,
        }
    }
}

/// The track table: shown columns in order and the secondary sort.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    /// Column ids in display order (`browser::columns::COLUMNS`); empty =
    /// the default set.
    pub columns: Vec<String>,
    /// Secondary sort columns (⇧-click in the header), in order.
    pub sort_then: Vec<SortSpec>,
    /// Order of the KEY column: "circle" (of fifths) or "alpha".
    pub key_sort: String,
    /// Text size of the track table in px (0 = the default, 14).
    pub font_size: u32,
    /// Row height of the track table: "compact", "normal" or "roomy".
    pub line_spacing: String,
    /// Widths (px) of columns the user dragged; the others keep their
    /// default (fixed, or a share of the free width).
    pub widths: std::collections::BTreeMap<String, f32>,
    /// The ARTWORK column (added in 0.1) was put into a column choice made
    /// before it existed, once. Missing in older settings = not yet.
    #[serde(default)]
    pub artwork_offered: bool,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            sort_then: Vec::new(),
            key_sort: "circle".into(),
            font_size: 14,
            line_spacing: "normal".into(),
            widths: Default::default(),
            artwork_offered: true,
        }
    }
}

/// One sort column and its direction.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SortSpec {
    pub column: String,
    pub descending: bool,
}

/// Channel FX names stored in [`PerformSettings::channel_fx`], in panel order.
pub const CHANNEL_FX: [&str; 9] = [
    "filter", "echo", "noise", "space", "crush", "pitch", "dub_echo", "sweep", "smart",
];

/// Default Channel FX of controller slots 1–4.
pub const CHANNEL_FX_SLOTS: [&str; 4] = ["echo", "dub_echo", "space", "sweep"];

/// The update check (SPEC §14.1; Preferences > Advanced).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Check GitHub for a new version at start and once a day.
    pub auto_check: bool,
    /// Offer pre-releases too.
    pub prereleases: bool,
    /// The version the user chose to skip ("SKIP THIS VERSION").
    pub skip_version: String,
    /// Last successful check, seconds since 1970 (0 = never).
    pub last_check: i64,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            prereleases: false,
            skip_version: String::new(),
            last_check: 0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio: AudioSettings::default(),
            view: ViewSettings::default(),
            analysis: AnalysisSettings::default(),
            devices: DeviceSyncSettings::default(),
            queue: QueueSettings::default(),
            controller: ControllerSettings::default(),
            recording: RecordingSettings::default(),
            advanced: AdvancedSettings::default(),
            update: UpdateSettings::default(),
            perform: PerformSettings::default(),
            browser: BrowserSettings::default(),
            deck: DeckSettings::default(),
            mixer: MixerSettings::default(),
            soulseek: SoulseekSettings::default(),
            beatport: BeatportSettings::default(),
            spotify: SpotifySettings::default(),
            tag_cleaner: TagCleanerSettings::default(),
        }
    }
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            device: String::new(),
            buffer: 0,
            sample_rate: 0,
            headphones: "auto".into(),
            master: "12".into(),
            cue_device: String::new(),
            split_one: false,
            mixer: "internal".into(),
            deck_outputs: vec!["12".into(), "34".into(), "56".into(), "78".into()],
            clock_out: String::new(),
        }
    }
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            language: String::new(),
            key_notation: "camelot".into(),
            scale: 1.0,
            colorblind_safe: false,
            high_contrast: false,
            gig_restore: None,
            reduced_motion: false,
            appearance: "dark".into(),
            theme: "default".into(),
            waveform: "3band".into(),
            waveform_low: String::new(),
            waveform_mid: String::new(),
            waveform_high: String::new(),
            phrases: true,
            phrases_overview: true,
            phrase_types: "names".into(),
            bar_counter: "to-phrase".into(),
            deck_time: "tempo".into(),
            first_start: String::new(),
            zoom_span: 8.0,
            deck_zoom: None,
            player_zoom: 0,
            tooltips: true,
            club_other_beat: true,
            incoming_overlay: true,
            calm_waveform: false,
            touch_layout: false,
            touch_offered: false,
            low_cpu: false,
        }
    }
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        let d = od_analysis::AnalysisOptions::default();
        Self {
            bpm_min: d.min_bpm as u32,
            bpm_max: d.max_bpm as u32,
            detect_key: true,
            detect_phrases: d.detect_phrases,
            auto_analyse: true,
            auto_cues: false,
            stems_backend: "local".into(),
            stems_remote_url: String::new(),
        }
    }
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            format: "wav".into(),
            folder: String::new(),
            auto_split: false,
            silence_start: false,
            silence_stop: false,
            name_pattern: String::new(),
            gain_db: 0.0,
            voice: false,
        }
    }
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            backup_on_start: true,
        }
    }
}

pub const BUFFER_SIZES: [u32; 6] = [0, 64, 128, 256, 512, 1024];
pub const SAMPLE_RATES: [u32; 3] = [0, 44_100, 48_000];
pub const SCALES: [f32; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// Bar counter modes of the decks, in the order Preferences lists them.
pub const BAR_COUNTERS: [&str; 3] = ["to-phrase", "to-memory-cue", "up"];
/// Remaining-time displays of the decks, in the order Preferences lists them.
pub const DECK_TIMES: [&str; 3] = ["track", "tempo", "both"];
/// How phrase types show on the phrase bar: names on the colour blocks, or
/// colours only.
pub const PHRASE_TYPES: [&str; 2] = ["names", "colors"];
/// Appearance modes, in the order the top-bar button cycles them.
pub const APPEARANCES: [&str; 3] = ["dark", "light", "system"];
/// The BPM ranges offered for tempo detection; the first is the default.
pub const BPM_RANGES: [(u32, u32); 5] = [(70, 180), (58, 115), (98, 195), (118, 236), (150, 300)];

impl Settings {
    /// Reads the settings from JSON; unknown or broken values fall back to
    /// their defaults.
    pub fn from_json(text: &str) -> Self {
        serde_json::from_str::<Settings>(text)
            .map(Settings::sanitized)
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Clamps values into their valid ranges.
    pub fn sanitized(mut self) -> Self {
        // A column choice from before the ARTWORK column existed gets it once
        // (in front, where covers sit); removing it afterwards sticks.
        let b = &mut self.browser;
        if !b.artwork_offered {
            if !b.columns.is_empty() && !b.columns.iter().any(|c| c == "artwork") {
                b.columns.insert(0, "artwork".into());
            }
            b.artwork_offered = true;
        }
        let p = &mut self.perform;
        if !crate::deck_layout::LEVELS.contains(&p.layout.as_str()) {
            p.layout = "standard".into();
        }
        p.hidden
            .retain(|g| crate::deck_layout::HIDEABLE.contains(&g.as_str()));
        p.hidden.sort();
        p.hidden.dedup();
        for l in &mut p.saved_layouts {
            if !crate::deck_layout::LEVELS.contains(&l.layout.as_str()) {
                l.layout = "standard".into();
            }
            l.hidden
                .retain(|g| crate::deck_layout::HIDEABLE.contains(&g.as_str()));
        }
        p.saved_layouts.retain(|l| !l.name.trim().is_empty());
        let v = &mut self.view;
        if !(0.75..=2.0).contains(&v.scale) || !v.scale.is_finite() {
            v.scale = 1.0;
        }
        if !["camelot", "openkey", "musical"].contains(&v.key_notation.as_str()) {
            v.key_notation = "camelot".into();
        }
        if !["", "en", "de", "es"].contains(&v.language.as_str()) {
            v.language = String::new();
        }
        if !BAR_COUNTERS.contains(&v.bar_counter.as_str()) {
            v.bar_counter = "to-phrase".into();
        }
        if !DECK_TIMES.contains(&v.deck_time.as_str()) {
            v.deck_time = "tempo".into();
        }
        if !APPEARANCES.contains(&v.appearance.as_str()) {
            v.appearance = "dark".into();
        }
        v.theme = crate::palette::canonical(&v.theme).to_string();
        if !["3band", "mono", "rgb"].contains(&v.waveform.as_str()) {
            v.waveform = "3band".into();
        }
        for band in [&mut v.waveform_low, &mut v.waveform_mid, &mut v.waveform_high] {
            if crate::render::parse_hex(band).is_none() {
                band.clear();
            }
        }
        if !PHRASE_TYPES.contains(&v.phrase_types.as_str()) {
            v.phrase_types = "names".into();
        }
        let a = &mut self.analysis;
        a.bpm_min = a.bpm_min.clamp(40, 200);
        a.bpm_max = a.bpm_max.clamp(a.bpm_min + 20, 300);
        if !["auto", "34", "off"].contains(&self.audio.headphones.as_str()) {
            self.audio.headphones = "auto".into();
        }
        if !["wav", "flac", "wav+mp3"].contains(&self.recording.format.as_str()) {
            self.recording.format = "wav".into();
        }
        self.soulseek.socket = self.soulseek.socket.trim().to_string();
        self.soulseek.download_dir = self.soulseek.download_dir.trim().to_string();
        clean_soulseek_history(&mut self.soulseek.recent_searches);
        if self.perform.channel_fx == "auto" {
            self.perform.channel_fx = "smart".into();
        }
        if !CHANNEL_FX.contains(&self.perform.channel_fx.as_str()) {
            self.perform.channel_fx = "filter".into();
        }
        self.perform.channel_fx_slots.resize(4, String::new());
        self.perform.channel_fx_slots.truncate(4);
        for (i, slot) in self.perform.channel_fx_slots.iter_mut().enumerate() {
            if slot == "auto" {
                *slot = "smart".into();
            }
            if !CHANNEL_FX.contains(&slot.as_str()) {
                *slot = CHANNEL_FX_SLOTS[i].into();
            }
        }
        if !(1..=4).contains(&self.perform.channel_fx_slot) {
            self.perform.channel_fx_slot = 1;
        }
        if !self.browser.columns.is_empty() {
            self.browser.columns = crate::browser::sanitize_columns(&self.browser.columns);
        }
        if !["circle", "alpha"].contains(&self.browser.key_sort.as_str()) {
            self.browser.key_sort = "circle".into();
        }
        self.browser
            .sort_then
            .retain(|s| crate::browser::sort_key_known(&s.column));
        self.browser.sort_then.truncate(3);
        if !FONT_SIZES.contains(&self.browser.font_size) {
            self.browser.font_size = 14;
        }
        if !LINE_SPACINGS.contains(&self.browser.line_spacing.as_str()) {
            self.browser.line_spacing = "normal".into();
        }
        if !ZOOM_SPANS.contains(&self.view.zoom_span) {
            self.view.zoom_span = 8.0;
        }
        if let Some(z) = self.view.deck_zoom {
            if !z.is_finite() {
                self.view.deck_zoom = None;
            } else {
                self.view.deck_zoom = Some(z.clamp(0.125, 4.0));
            }
        }
        self.view.player_zoom = self.view.player_zoom.clamp(-2, 3);
        let d = &mut self.deck;
        if !TEMPO_RANGES.contains(&d.tempo_range.as_str()) {
            d.tempo_range = "ten".into();
        }
        if !JOG_MODES.contains(&d.jog_mode.as_str()) {
            d.jog_mode = "vinyl".into();
        }
        if !SYNC_MODES.contains(&d.sync_mode.as_str()) {
            d.sync_mode = "beat".into();
        }
        d.decks.resize(4, DeckMemory::default());
        for m in &mut d.decks {
            if !m.tempo_range.is_empty() && !TEMPO_RANGES.contains(&m.tempo_range.as_str()) {
                m.tempo_range.clear();
            }
        }
        let m = &mut self.mixer;
        if !EQ_MODES.contains(&m.eq_mode.as_str()) {
            m.eq_mode = "isolator".into();
        }
        if !FADER_CURVES.contains(&m.fader_curve.as_str()) {
            m.fader_curve = "smooth".into();
        }
        if !CROSSFADER_CURVES.contains(&m.crossfader_curve.as_str()) {
            m.crossfader_curve = "constant_power".into();
        }
        let r = &mut self.recording;
        r.gain_db = if r.gain_db.is_finite() {
            r.gain_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        r.name_pattern = r
            .name_pattern
            .trim()
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':') && !c.is_control())
            .collect();
        self
    }

    /// Row height of the track table (px) for the line spacing.
    pub fn row_height(&self) -> f32 {
        match self.browser.line_spacing.as_str() {
            "compact" => 22.0,
            "roomy" => 34.0,
            _ => 28.0,
        }
    }

    /// Applies preference values read from another application's settings
    /// (`(json path, value)` as `od_import::settings` writes
    /// them). Unknown keys and values are skipped; returns the keys applied.
    pub fn apply_values(&mut self, values: &[(String, String)]) -> Vec<String> {
        let mut applied = Vec::new();
        let flag = |v: &str| match v {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        for (k, v) in values {
            // Per-deck values: the first deck that carries one wins.
            let key = match k.split_once('.') {
                Some((d, rest)) if d.starts_with("deck") && d[4..].parse::<u8>().is_ok() => {
                    format!("deck.{rest}")
                }
                _ => k.clone(),
            };
            if key.starts_with("deck.") && applied.contains(&key) {
                continue;
            }
            let ok = match key.as_str() {
                "view.language" => ["en", "de", "es"]
                    .contains(&v.as_str())
                    .then(|| self.view.language = v.clone())
                    .is_some(),
                "view.key_notation" => ["camelot", "openkey", "musical"]
                    .contains(&v.as_str())
                    .then(|| self.view.key_notation = v.clone())
                    .is_some(),
                "view.waveform" => ["3band", "mono", "rgb"]
                    .contains(&v.as_str())
                    .then(|| self.view.waveform = v.clone())
                    .is_some(),
                "view.waveform_low" => crate::render::parse_hex(v)
                    .map(|_| self.view.waveform_low = v.clone())
                    .is_some(),
                "view.waveform_mid" => crate::render::parse_hex(v)
                    .map(|_| self.view.waveform_mid = v.clone())
                    .is_some(),
                "view.waveform_high" => crate::render::parse_hex(v)
                    .map(|_| self.view.waveform_high = v.clone())
                    .is_some(),
                "view.phrases" => flag(v).map(|b| self.view.phrases = b).is_some(),
                "view.bar_counter" => BAR_COUNTERS
                    .contains(&v.as_str())
                    .then(|| self.view.bar_counter = v.clone())
                    .is_some(),
                "view.deck_time" => DECK_TIMES
                    .contains(&v.as_str())
                    .then(|| self.view.deck_time = v.clone())
                    .is_some(),
                "analysis.bpm_min" => v.parse().map(|n| self.analysis.bpm_min = n).is_ok(),
                "analysis.bpm_max" => v.parse().map(|n| self.analysis.bpm_max = n).is_ok(),
                "analysis.detect_key" => flag(v).map(|b| self.analysis.detect_key = b).is_some(),
                "analysis.detect_phrases" => {
                    flag(v).map(|b| self.analysis.detect_phrases = b).is_some()
                }
                "analysis.auto_analyse" => {
                    flag(v).map(|b| self.analysis.auto_analyse = b).is_some()
                }
                "recording.folder" => (!v.is_empty())
                    .then(|| self.recording.folder = v.clone())
                    .is_some(),
                "recording.auto_split" => flag(v).map(|b| self.recording.auto_split = b).is_some(),
                "perform.quantize" => flag(v).map(|b| self.deck.quantize = b).is_some(),
                "deck.tempo_range" => TEMPO_RANGES
                    .contains(&v.as_str())
                    .then(|| self.deck.tempo_range = v.clone())
                    .is_some(),
                "deck.auto_cue" => flag(v).map(|b| self.deck.auto_cue = b).is_some(),
                "mixer.eq_mode" => EQ_MODES
                    .contains(&v.as_str())
                    .then(|| self.mixer.eq_mode = v.clone())
                    .is_some(),
                "mixer.fader_curve" => FADER_CURVES
                    .contains(&v.as_str())
                    .then(|| self.mixer.fader_curve = v.clone())
                    .is_some(),
                "mixer.crossfader_curve" => CROSSFADER_CURVES
                    .contains(&v.as_str())
                    .then(|| self.mixer.crossfader_curve = v.clone())
                    .is_some(),
                _ => false,
            };
            if ok {
                applied.push(key);
            }
        }
        *self = self.clone().sanitized();
        applied
    }

    pub fn key_notation(&self) -> KeyNotation {
        match self.view.key_notation.as_str() {
            "openkey" => KeyNotation::OpenKey,
            "musical" => KeyNotation::Musical,
            _ => KeyNotation::Camelot,
        }
    }

    /// The interface language: the setting, else the system's.
    pub fn language(&self) -> String {
        if self.view.language.is_empty() {
            std::env::var("LANG").unwrap_or_default()
        } else {
            self.view.language.clone()
        }
    }

    /// How the KEY column sorts.
    pub(crate) fn key_order(&self) -> crate::browser::KeyOrder {
        if self.browser.key_sort == "alpha" {
            crate::browser::KeyOrder::Alphabetical(self.key_notation())
        } else {
            crate::browser::KeyOrder::Circle
        }
    }

    pub fn analysis_options(&self, lite: bool) -> od_analysis::AnalysisOptions {
        od_analysis::AnalysisOptions {
            min_bpm: self.analysis.bpm_min as f64,
            max_bpm: self.analysis.bpm_max as f64,
            detect_phrases: self.analysis.detect_phrases,
            lite,
        }
    }

    pub fn recordings_dir(&self) -> PathBuf {
        if self.recording.folder.is_empty() {
            default_recordings_dir(&std::env::home_dir().unwrap_or_default())
        } else {
            PathBuf::from(&self.recording.folder)
        }
    }
}

/// `~/Music/OpenDJDecks Recordings`.
fn default_recordings_dir(home: &Path) -> PathBuf {
    home.join("Music/OpenDJDecks Recordings")
}

pub fn notation_name(n: KeyNotation) -> &'static str {
    match n {
        KeyNotation::Camelot => "camelot",
        KeyNotation::OpenKey => "openkey",
        KeyNotation::Musical => "musical",
    }
}

/// Command-line flags that override the stored settings for this run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overrides {
    pub language: Option<String>,
    pub key_notation: Option<KeyNotation>,
    pub scale: Option<f32>,
    pub colorblind_safe: Option<bool>,
    pub high_contrast: Option<bool>,
    pub reduced_motion: Option<bool>,
    pub appearance: Option<String>,
}

impl Overrides {
    /// The settings in effect: `stored` with the overrides applied.
    pub fn apply(&self, stored: &Settings) -> Settings {
        let mut s = stored.clone();
        if let Some(l) = &self.language {
            s.view.language = if l.starts_with("de") {
                "de".into()
            } else if l.starts_with("es") {
                "es".into()
            } else {
                "en".into()
            };
        }
        if let Some(k) = self.key_notation {
            s.view.key_notation = notation_name(k).into();
        }
        if let Some(f) = self.scale {
            s.view.scale = f;
        }
        if let Some(b) = self.colorblind_safe {
            s.view.colorblind_safe = b;
        }
        if let Some(b) = self.high_contrast {
            s.view.high_contrast = b;
        }
        if let Some(b) = self.reduced_motion {
            s.view.reduced_motion = b;
        }
        if let Some(a) = &self.appearance {
            s.view.appearance = a.clone();
            s = s.sanitized();
        }
        s
    }
}

/// App-wide configuration outside the library: where the library is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub library: Option<PathBuf>,
}

impl GlobalConfig {
    pub fn path() -> PathBuf {
        od_library::data_dir().join("config.toml")
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string(self).unwrap_or_default())
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::path())
    }
}

/// The library the app opens: the `--library` flag, else the configured
/// location, else the default.
pub fn library_path(flag: Option<PathBuf>) -> PathBuf {
    flag.or_else(|| {
        GlobalConfig::load()
            .library
    })
    .unwrap_or_else(od_library::Library::default_path)
}

#[cfg(test)]
mod tests {

    #[test]
    fn stick_player_settings_follow_the_deck_defaults() {
        let mut s = Settings::default();
        s.deck.quantize = false;
        s.deck.tempo_range = "sixteen".into();
        s.deck.jog_mode = "bend".into();
        s.view.language = "de".into();
        let p = od_devices::club_usb::player_settings(Some(&stick_player_settings(&s)));
        assert!(!p.quantize && !p.jog_vinyl && p.auto_cue);
        assert_eq!(
            p.tempo_range,
            od_format_clubusb::mysetting::TempoRange::Sixteen
        );
        assert_eq!(p.language, od_format_clubusb::mysetting::Language::German);
    }

    #[test]
    fn older_column_choice_gets_the_artwork_column_once() {
        let old = r#"{"browser": {"columns": ["preview", "title", "bpm"]}}"#;
        let s = Settings::from_json(old);
        assert_eq!(s.browser.columns, ["artwork", "preview", "title", "bpm"]);
        // Removed again by the user: stays removed.
        let mut s = s;
        s.browser.columns.remove(0);
        let s = Settings::from_json(&s.to_json());
        assert_eq!(s.browser.columns, ["preview", "title", "bpm"]);
    }

    use super::*;

    #[test]
    fn recordings_stay_in_the_folder_from_before_the_rename() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        assert_eq!(
            default_recordings_dir(home),
            home.join("Music/OpenDJDecks Recordings")
        );
    }

    #[test]
    fn json_round_trip() {
        let mut s = Settings::default();
        s.audio.device = "Test Controller".into();
        s.audio.buffer = 256;
        s.view.language = "de".into();
        s.view.key_notation = "openkey".into();
        s.view.scale = 1.25;
        s.view.high_contrast = true;
        s.view.appearance = "system".into();
        s.view.theme = "gruvbox".into();
        s.analysis.bpm_min = 78;
        s.analysis.bpm_max = 155;
        s.recording.format = "flac".into();
        s.recording.auto_split = true;
        s.controller.mapping_file = "/tmp/my.toml".into();
        s.update.auto_check = false;
        s.update.prereleases = true;
        s.update.skip_version = "0.2.0".into();
        s.update.last_check = 1_790_000_000;
        s.perform.fx_panel = true;
        s.perform.sampler_panel = true;
        s.perform.channel_fx = "dub_echo".into();
        s.browser.columns = vec!["title".into(), "album".into(), "bpm".into()];
        s.browser.sort_then = vec![SortSpec {
            column: "bpm".into(),
            descending: true,
        }];
        s.browser.font_size = 16;
        s.browser.line_spacing = "roomy".into();
        s.view.zoom_span = 16.0;
        s.deck.tempo_range = "sixteen".into();
        s.deck.quantize = false;
        s.deck.jog_mode = "bend".into();
        s.deck.auto_cue = false;
        s.mixer.eq_mode = "classic".into();
        s.mixer.fader_curve = "linear".into();
        s.mixer.crossfader_curve = "cut".into();
        s.mixer.auto_gain = false;
        s.recording.silence_stop = true;
        s.recording.name_pattern = "Club {date}".into();
        s.recording.gain_db = -6.0;
        assert_eq!(Settings::from_json(&s.to_json()), s);
        assert_eq!(
            Settings::from_json(&Settings::default().to_json()),
            Settings::default()
        );
    }

    #[test]
    fn missing_and_broken_values_fall_back() {
        let s = Settings::from_json(
            r#"{"view": {"scale": 9.0, "key_notation": "solfege"}, "audio": {"buffer": 512}}"#,
        );
        assert_eq!(s.view.scale, 1.0);
        assert_eq!(s.view.key_notation, "camelot");
        assert_eq!(s.view.appearance, "dark");
        assert_eq!(s.view.bar_counter, "to-phrase");
        assert_eq!(
            Settings::from_json(r#"{"view": {"bar_counter": "sideways"}}"#)
                .view
                .bar_counter,
            "to-phrase"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"bar_counter": "up"}}"#)
                .view
                .bar_counter,
            "up"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"appearance": "sepia"}}"#)
                .view
                .appearance,
            "dark"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"appearance": "light"}}"#)
                .view
                .appearance,
            "light"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"theme": "sepia"}}"#)
                .view
                .theme,
            "default"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"theme": "instrument"}}"#)
                .view
                .theme,
            "default"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"theme": "nord"}}"#)
                .view
                .theme,
            "nord"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"theme": "ristretto"}}"#)
                .view
                .theme,
            "ristretto"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"theme": "system"}}"#)
                .view
                .theme,
            "system"
        );
        assert_eq!(s.audio.buffer, 512);
        assert_eq!(s.audio.headphones, "auto");
        assert!(s.analysis.auto_analyse);
        assert!(!s.analysis.auto_cues, "cues like my others is opt-in");
        // Settings stored before the update check existed: checks are on.
        assert!(s.update.auto_check && !s.update.prereleases);
        assert_eq!(Settings::from_json("not json"), Settings::default());
        // Panels start closed; an unknown channel FX falls back to the filter.
        assert!(!s.perform.fx_panel && !s.perform.sampler_panel);
        assert_eq!(
            Settings::from_json(r#"{"perform": {"channel_fx": "laser"}}"#)
                .perform
                .channel_fx,
            "filter"
        );
        assert_eq!(
            Settings::from_json(r#"{"perform": {"channel_fx": "auto"}}"#)
                .perform
                .channel_fx,
            "smart"
        );
        let slots = Settings::default().perform;
        assert_eq!(slots.channel_fx_slots, ["echo", "dub_echo", "space", "sweep"]);
        assert_eq!(slots.channel_fx_slot, 1);
        let bad = Settings::from_json(
            r#"{"perform": {"channel_fx_slots": ["laser", "auto"], "channel_fx_slot": 9}}"#,
        )
        .perform;
        assert_eq!(bad.channel_fx_slots, ["echo", "smart", "space", "sweep"]);
        assert_eq!(bad.channel_fx_slot, 1);
    }

    #[test]
    fn phrase_display_options() {
        let d = Settings::default();
        assert!(
            d.view.phrases && d.view.phrases_overview,
            "phrases on both waveforms by default"
        );
        assert_eq!(d.view.phrase_types, "names");
        // Settings stored before the options existed keep phrases everywhere.
        let old = Settings::from_json(r#"{"view": {"phrases": false}}"#);
        assert!(!old.view.phrases && old.view.phrases_overview && old.view.phrase_types == "names");
        assert_eq!(
            Settings::from_json(r#"{"view": {"phrase_types": "colors"}}"#)
                .view
                .phrase_types,
            "colors"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"phrase_types": "glyphs"}}"#)
                .view
                .phrase_types,
            "names"
        );
    }

    #[test]
    fn new_values_fall_back_and_row_heights() {
        let s = Settings::from_json(
            r#"{"deck": {"tempo_range": "huge", "jog_mode": "spin"}, "mixer": {"eq_mode": "x", "fader_curve": "y", "crossfader_curve": "z"}, "browser": {"font_size": 99, "line_spacing": "airy"}, "view": {"zoom_span": 3.0}, "recording": {"gain_db": 40.0, "name_pattern": " a/b:c "}}"#,
        );
        assert_eq!(
            (s.deck.tempo_range.as_str(), s.deck.jog_mode.as_str()),
            ("ten", "vinyl")
        );
        assert_eq!(
            (
                s.mixer.eq_mode.as_str(),
                s.mixer.fader_curve.as_str(),
                s.mixer.crossfader_curve.as_str()
            ),
            ("isolator", "smooth", "constant_power")
        );
        assert_eq!(
            (
                s.browser.font_size,
                s.browser.line_spacing.as_str(),
                s.view.zoom_span
            ),
            (14, "normal", 8.0)
        );
        assert_eq!(s.recording.gain_db, 12.0);
        assert_eq!(s.recording.name_pattern, "abc");
        // Settings stored before these existed keep the defaults.
        let old = Settings::from_json(r#"{"view": {"language": "de"}}"#);
        assert!(old.deck.quantize && old.deck.auto_cue && old.mixer.auto_gain);
        let mut r = Settings::default();
        assert_eq!(r.row_height(), 28.0);
        r.browser.line_spacing = "compact".into();
        assert_eq!(r.row_height(), 22.0);
        r.browser.line_spacing = "roomy".into();
        assert_eq!(r.row_height(), 34.0);
    }

    #[test]
    fn the_console_state_survives_the_settings_store() {
        let mut s = Settings::default();
        s.mixer.channels = vec![
            ChannelMemory {
                xf: "b".into(),
                channel_fx: "echo".into(),
                channel_fx_amount: -0.4,
            },
            ChannelMemory {
                xf: "thru".into(),
                channel_fx: "filter".into(),
                channel_fx_amount: 0.25,
            },
        ];
        s.mixer.units = vec![UnitMemory {
            kind: "ping_pong".into(),
            level: 0.3,
            beats: 0.75,
            param: -0.2,
            target: 2,
            multi: true,
            slots: vec![UnitMemory {
                kind: "reverb".into(),
                level: 0.6,
                beats: 1.5,
                param: 0.0,
                target: 2,
                multi: false,
                slots: Vec::new(),
            }],
        }];
        let back = Settings::from_json(&s.to_json());
        assert_eq!(back.mixer.channels, s.mixer.channels);
        assert_eq!(back.mixer.units, s.mixer.units);
        // An older store without the new fields still loads.
        let old = Settings::default();
        let back = Settings::from_json(&old.to_json());
        assert!(back.mixer.channels.is_empty() && back.mixer.units.is_empty());
    }

    fn values_from_other_software_are_applied() {
        let mut s = Settings::default();
        let v = |k: &str, x: &str| (k.to_string(), x.to_string());
        let applied = s.apply_values(&[
            v("view.key_notation", "musical"),
            v("view.phrases", "false"),
            v("analysis.bpm_min", "78"),
            v("analysis.bpm_max", "155"),
            v("perform.quantize", "false"),
            v("deck1.tempo_range", "six"),
            v("deck2.tempo_range", "wide"),
            v("deck1.auto_cue", "false"),
            v("deck1.keylock", "true"),
            v("mixer.eq_mode", "classic"),
            v("mixer.fader_curve", "sharp"),
            v("mixer.crossfader_curve", "cut"),
            v("recording.auto_split", "maybe"),
            v("view.time_display", "remain"),
        ]);
        assert_eq!(s.view.key_notation, "musical");
        assert!(!s.view.phrases && !s.deck.quantize && !s.deck.auto_cue);
        assert_eq!((s.analysis.bpm_min, s.analysis.bpm_max), (78, 155));
        assert_eq!(s.deck.tempo_range, "six", "the first deck wins");
        assert_eq!(
            (
                s.mixer.eq_mode.as_str(),
                s.mixer.fader_curve.as_str(),
                s.mixer.crossfader_curve.as_str()
            ),
            ("classic", "sharp", "cut")
        );
        assert!(
            !applied.contains(&"recording.auto_split".to_string()),
            "broken values are skipped"
        );
        assert!(
            !applied
                .iter()
                .any(|k| k.contains("keylock") || k.contains("time_display")),
            "unknown keys are skipped"
        );
        assert_eq!(applied.len(), 10);
    }

    #[test]
    fn library_meta_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = od_library::Library::open(&dir.path().join("library.sqlite")).unwrap();
        let mut s = Settings::default();
        s.view.phrases = false;
        s.view.phrases_overview = false;
        s.view.phrase_types = "colors".into();
        s.analysis.detect_key = false;
        lib.set_meta(META_SETTINGS, &s.to_json()).unwrap();
        drop(lib);
        let lib = od_library::Library::open(&dir.path().join("library.sqlite")).unwrap();
        let back = Settings::from_json(&lib.meta(META_SETTINGS).unwrap().unwrap());
        assert_eq!(back, s);
    }

    #[test]
    fn overrides_win_without_changing_the_stored_settings() {
        let mut stored = Settings::default();
        stored.view.key_notation = "musical".into();
        let o = Overrides {
            key_notation: Some(KeyNotation::OpenKey),
            language: Some("de_DE.UTF-8".into()),
            high_contrast: Some(true),
            ..Default::default()
        };
        let eff = o.apply(&stored);
        assert_eq!(eff.key_notation(), KeyNotation::OpenKey);
        assert_eq!(eff.view.language, "de");
        assert_eq!(
            Overrides {
                language: Some("es_ES.UTF-8".into()),
                ..Default::default()
            }
            .apply(&stored)
            .view.language,
            "es"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"language": "es"}}"#).view.language,
            "es"
        );
        assert_eq!(
            Settings::from_json(r#"{"view": {"language": "fr"}}"#).view.language,
            ""
        );
        assert!(eff.view.high_contrast);
        assert_eq!(stored.view.key_notation, "musical");
        assert_eq!(Overrides::default().apply(&stored), stored);
    }

    #[test]
    fn global_config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/config.toml");
        assert_eq!(GlobalConfig::load_from(&p), GlobalConfig::default());
        let c = GlobalConfig {
            library: Some("/music/lib.sqlite".into()),
        };
        c.save_to(&p).unwrap();
        assert_eq!(GlobalConfig::load_from(&p), c);
    }
}
