//! System theme (Preferences › View › Theme › System): the palette of the
//! desktop's own theme, on Omarchy the active `colors.toml`.
//!
//! Omarchy keeps the active theme in `~/.local/state/omarchy/current/`
//! (`theme/colors.toml`, `theme.name`, `theme.generation`); older releases
//! used `~/.config/omarchy/current/`. A theme change removes `theme/` and
//! moves the staged directory into its place, so the parent `current/` is
//! watched, not `theme/` itself. Without an Omarchy palette the System theme
//! is the Default palette and Appearance still picks dark or light.
//!
//! Light or dark follows Omarchy's own precedence: the `mode` key, the
//! legacy `theme_type` key, a `light.mode` file beside `colors.toml`, the
//! background's brightness, dark.

use crate::palette::{Palette, Rgb};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// `theme.generation` and `theme.name` beside the watched directory.
const STAMP_FILES: [&str; 2] = ["theme.generation", "theme.name"];

/// The Omarchy palette, re-read only when its files changed.
struct Cache {
    signature: String,
    palette: Option<Palette>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
/// Bumped by the watcher thread on every change in Omarchy's current folder.
static EVENTS: AtomicU64 = AtomicU64::new(0);
/// `EVENTS` as of the last tick.
static SEEN_EVENTS: AtomicU64 = AtomicU64::new(0);
/// Signature as of the last tick; `None` before the first tick.
static SEEN_SIGNATURE: Mutex<Option<String>> = Mutex::new(None);
#[cfg(target_os = "linux")]
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
/// Directories to watch, resolved once.
static WATCH_DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();

fn home() -> Option<PathBuf> {
    std::env::home_dir()
}

fn xdg(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `$XDG_STATE_HOME/omarchy/current`, else `~/.local/state/omarchy/current`.
fn state_current() -> Option<PathBuf> {
    let state = xdg("XDG_STATE_HOME").or_else(|| home().map(|h| h.join(".local/state")))?;
    Some(state.join("omarchy/current"))
}

/// `$XDG_CONFIG_HOME/omarchy/current`, else `~/.config/omarchy/current`.
fn config_current() -> Option<PathBuf> {
    let config = xdg("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config")))?;
    Some(config.join("omarchy/current"))
}

/// The active `colors.toml`: the state directory first, then the old
/// config directory.
fn colors_path() -> Option<PathBuf> {
    [state_current(), config_current()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("theme/colors.toml"))
        .find(|path| path.is_file())
}

fn file_stamp(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("{modified}:{}", meta.len())
        }
        Err(_) => "-".into(),
    }
}

/// What identifies the active Omarchy theme: which file, its time and size,
/// `theme.generation`, `theme.name` and whether `light.mode` exists.
fn signature() -> String {
    let Some(path) = colors_path() else {
        return "none".into();
    };
    let theme_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let current = theme_dir.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut parts = vec![path.display().to_string(), file_stamp(&path)];
    for name in STAMP_FILES {
        parts.push(std::fs::read_to_string(current.join(name)).unwrap_or_default().trim().to_string());
    }
    parts.push(if theme_dir.join("light.mode").exists() { "light.mode" } else { "" }.into());
    parts.join("|")
}

fn parse_hex(value: &str) -> Option<Rgb> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Rgb(((n >> 16) & 0xff) as u8, ((n >> 8) & 0xff) as u8, (n & 0xff) as u8))
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Rgb(ch(a.0, b.0), ch(a.1, b.1), ch(a.2, b.2))
}

const BLACK: Rgb = Rgb(0, 0, 0);
const WHITE: Rgb = Rgb(255, 255, 255);

/// Reads `colors.toml` into key → value (strings only).
fn read_table(text: &str) -> Option<HashMap<String, String>> {
    let table: toml::Table = text.parse().ok()?;
    Some(
        table
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.trim().to_string(), s.trim().to_string())))
            .collect(),
    )
}

struct Colors(HashMap<String, String>);

impl Colors {
    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str).filter(|v| !v.is_empty())
    }

    /// The first key that holds a colour.
    fn color(&self, keys: &[&str]) -> Option<Rgb> {
        keys.iter().find_map(|k| self.text(k).and_then(parse_hex))
    }

    /// Fills `key` from `fallback` when `key` has no colour.
    fn alias(&mut self, key: &str, fallbacks: &[&str]) {
        if self.color(&[key]).is_some() {
            return;
        }
        if let Some(value) = fallbacks.iter().find_map(|f| self.color(&[f])) {
            self.0.insert(key.to_string(), value_hex(value));
        }
    }
}

fn value_hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

/// Omarchy's alias and derivation cascade (`omarchy-theme-color`), so
/// minimal and legacy themes resolve like they do on the desktop.
fn resolve_aliases(colors: &mut Colors) {
    for (key, short) in [
        ("background", "bg"),
        ("dark_background", "dark_bg"),
        ("darker_background", "darker_bg"),
        ("lighter_background", "lighter_bg"),
        ("foreground", "fg"),
        ("dark_foreground", "dark_fg"),
        ("light_foreground", "light_fg"),
        ("bright_foreground", "bright_fg"),
    ] {
        colors.alias(key, &[short]);
    }
    colors.alias("background", &["color0"]);
    colors.alias("foreground", &["color7"]);
    for (key, ansi) in [
        ("red", "color1"),
        ("green", "color2"),
        ("yellow", "color3"),
        ("blue", "color4"),
        ("magenta", "color5"),
        ("cyan", "color6"),
        ("bright_red", "color9"),
        ("bright_green", "color10"),
        ("bright_yellow", "color11"),
        ("bright_blue", "color12"),
        ("bright_magenta", "color13"),
        ("bright_cyan", "color14"),
    ] {
        colors.alias(key, &[ansi]);
    }
    colors.alias("magenta", &["purple"]);
    colors.alias("bright_magenta", &["bright_purple"]);
    colors.alias("light_foreground", &["color7", "foreground"]);
    colors.alias("bright_foreground", &["color15", "foreground"]);
    colors.alias("lighter_background", &["color0", "background"]);
    colors.alias("dark_foreground", &["color8", "foreground"]);
    colors.alias("muted", &["color8", "dark_foreground"]);
    colors.alias("selection", &["selection_background", "color8", "color0", "background"]);
    colors.alias("orange", &["yellow"]);
    colors.alias("accent", &["blue", "color4"]);
}

fn mode_is_light(colors: &Colors, light_mode_file: bool, background: Option<Rgb>) -> bool {
    if let Some(mode) = colors.text("mode").or_else(|| colors.text("theme_type")) {
        return mode.eq_ignore_ascii_case("light");
    }
    if light_mode_file {
        return true;
    }
    match background {
        Some(bg) => u32::from(bg.0) + u32::from(bg.1) + u32::from(bg.2) > 382,
        None => false,
    }
}

/// Maps an Omarchy `colors.toml` to an OpenDJDecks palette. `None` when the
/// text is not TOML or names no background.
pub(crate) fn palette_from_colors(text: &str, light_mode_file: bool) -> Option<Palette> {
    let mut colors = Colors(read_table(text)?);
    resolve_aliases(&mut colors);
    let background = colors.color(&["background"])?;
    let light = mode_is_light(&colors, light_mode_file, Some(background));
    let fallback = crate::palette::default_palette(light);
    let toward_ink = if light { BLACK } else { WHITE };

    let foreground = colors.color(&["foreground"]).unwrap_or(fallback.bone_2);
    let bright_foreground = colors.color(&["bright_foreground"]).unwrap_or(foreground);
    let dark_foreground = colors.color(&["dark_foreground"]).unwrap_or(foreground);

    let ground = background;
    let ground_band = colors
        .color(&["dark_background"])
        .unwrap_or_else(|| mix(ground, BLACK, 0.12));
    let mut plate = colors
        .color(&["lighter_background"])
        .unwrap_or_else(|| mix(ground, toward_ink, 0.08));
    if plate == ground {
        plate = mix(ground, toward_ink, 0.08);
    }
    let mut plate_raised = colors.color(&["selection"]).unwrap_or_else(|| mix(plate, toward_ink, 0.08));
    if plate_raised == plate || plate_raised == ground {
        plate_raised = mix(plate, toward_ink, 0.08);
    }
    let rule = colors.color(&["muted"]).unwrap_or_else(|| mix(ground, foreground, 0.18));
    let rule_strong = mix(rule, foreground, 0.35);

    // Ink: the strongest foreground for primary legends, the plain one for
    // secondary, and a step toward the muted foreground for the faintest.
    let bone = if light {
        colors.color(&["bright_foreground", "foreground"]).unwrap_or(fallback.bone)
    } else {
        bright_foreground
    };
    let bone_2 = foreground;
    let bone_3 = if light {
        colors.color(&["light_foreground"]).unwrap_or(foreground)
    } else {
        mix(foreground, dark_foreground, 0.25)
    };

    // Signal lines: the bright ANSI variant on dark grounds, the plain one
    // on light grounds. A hue the theme does not define keeps Default's.
    let tone = |bright: &str, plain: &str, fallback: Rgb| {
        let order: [&str; 2] = if light { [plain, bright] } else { [bright, plain] };
        colors.color(&order).unwrap_or(fallback)
    };
    let w405 = tone("bright_magenta", "magenta", fallback.w405);
    let w436 = tone("bright_blue", "blue", fallback.w436);
    let w486 = tone("bright_cyan", "cyan", fallback.w486);
    let w546 = tone("bright_green", "green", fallback.w546);
    let w589 = colors.color(&["yellow"]).unwrap_or(fallback.w589);
    let w615 = colors
        .color(&["orange"])
        .or_else(|| colors.color(&["bright_yellow"]))
        .unwrap_or(fallback.w615);
    let w656 = tone("bright_red", "red", fallback.w656);

    Some(Palette {
        light,
        ground,
        ground_band,
        plate,
        plate_raised,
        rule,
        rule_strong,
        bone,
        bone_2,
        bone_3,
        w405,
        w436,
        w486,
        w546,
        w589,
        w615,
        w656,
        wave_low: w405,
        wave_mid: w486,
        wave_high: w589,
    })
}

fn load() -> Option<Palette> {
    let path = colors_path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let light_mode_file = path.parent().is_some_and(|dir| dir.join("light.mode").exists());
    palette_from_colors(&text, light_mode_file)
}

/// The active Omarchy palette, or `None` when there is no readable
/// Omarchy `colors.toml`. Cached until the files change.
pub(crate) fn current() -> Option<Palette> {
    let signature = signature();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = cache.as_ref()
        && cached.signature == signature
    {
        return cached.palette;
    }
    let palette = load();
    *cache = Some(Cache { signature, palette });
    palette
}

/// Whether Omarchy's theme changed since the previous call. The watcher
/// thread reports changes at once; the signature check also catches a
/// folder that did not exist at start-up or a missed event.
pub(crate) fn poll_changed() -> bool {
    let events = EVENTS.load(Ordering::Relaxed);
    let _events_seen = SEEN_EVENTS.swap(events, Ordering::Relaxed) != events;
    let signature = signature();
    let mut seen = SEEN_SIGNATURE.lock().unwrap_or_else(|e| e.into_inner());
    let signature_changed = seen.as_ref().is_some_and(|s| *s != signature);
    *seen = Some(signature);
    signature_changed
}

#[cfg(target_os = "linux")]
fn watch_dirs() -> &'static [PathBuf] {
    WATCH_DIRS.get_or_init(|| [state_current(), config_current()].into_iter().flatten().collect())
}

/// Starts watching Omarchy's current-theme folders. Called once with the app.
pub(crate) fn wire() {
    *SEEN_SIGNATURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(signature());
    #[cfg(target_os = "linux")]
    start_watcher();
}

#[cfg(target_os = "linux")]
fn start_watcher() {
    use notify::{RecursiveMode, Watcher};
    if WATCHER_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let spawned = std::thread::Builder::new().name("od-system-theme".into()).spawn(|| {
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res
                && !matches!(event.kind, notify::EventKind::Access(_))
            {
                EVENTS.fetch_add(1, Ordering::Relaxed);
            }
        });
        let Ok(mut watcher) = watcher else {
            tracing::debug!("system theme: no file watcher; polling instead");
            return;
        };
        let mut watched: Vec<PathBuf> = Vec::new();
        loop {
            // A folder that does not exist yet (Omarchy installed later, or
            // before its first theme change) is picked up when it appears.
            // A replaced directory drops its watch, so re-arm missing ones.
            for dir in watch_dirs() {
                if watched.contains(dir) && dir.is_dir() {
                    continue;
                }
                watched.retain(|d| d != dir);
                if dir.is_dir() && watcher.watch(dir, RecursiveMode::NonRecursive).is_ok() {
                    watched.push(dir.clone());
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
            // Watches on a directory that was removed and recreated are
            // gone; check them again.
            watched.retain(|dir| dir.is_dir());
        }
    });
    if spawned.is_err() {
        WATCHER_STARTED.store(false, Ordering::Relaxed);
    }
}

/// Periodic check from the app tick. When Omarchy's theme changed, the
/// System card and, if System is the chosen theme, every window repaint.
pub(crate) fn tick(app: &crate::app::App) {
    if !poll_changed() {
        return;
    }
    // Drop the cache so the repaint reads the new file even if only the
    // watcher noticed.
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let system = app.state.borrow().settings.view.theme == "system";
    if system {
        tracing::debug!("system theme changed");
        crate::preferences::refresh_live(app);
        crate::preferences::redraw_waveforms(app);
    } else if app.prefs.borrow().window.is_some() {
        crate::preferences::refresh(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: &str = r##"
mode = "dark"
accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"
background = "#1a1b26"
dark_background = "#13141c"
darker_background = "#0e0e14"
lighter_background = "#24283b"
foreground = "#a9b1d6"
dark_foreground = "#5d658e"
light_foreground = "#b4bee6"
bright_foreground = "#c0caf5"
red = "#f7768e"
yellow = "#e0af68"
orange = "#eb927b"
green = "#9ece6a"
cyan = "#449dab"
blue = "#7aa2f7"
magenta = "#ad8ee6"
brown = "#865f54"
bright_red = "#ff7a93"
bright_yellow = "#ff9e64"
bright_green = "#b9f27c"
bright_cyan = "#0db9d7"
bright_blue = "#7da6ff"
bright_magenta = "#bb9af7"
"##;

    const LIGHT: &str = r##"
mode = "light"
accent = "#205EA6"
selection = "#CECDC3"
muted = "#B7B5AC"
background = "#FFFCF0"
dark_background = "#f2efe4"
lighter_background = "#E6E4D9"
foreground = "#100F0F"
dark_foreground = "#878580"
light_foreground = "#403E3C"
bright_foreground = "#100F0F"
red = "#D14D41"
yellow = "#D0A215"
orange = "#d0772b"
green = "#879A39"
cyan = "#3AA99F"
blue = "#205EA6"
magenta = "#CE5D97"
"##;

    #[test]
    fn full_dark_palette() {
        let p = palette_from_colors(DARK, false).expect("palette");
        assert!(!p.light);
        assert_eq!(p.ground, Rgb(0x1a, 0x1b, 0x26));
        assert_eq!(p.ground_band, Rgb(0x13, 0x14, 0x1c));
        assert_eq!(p.plate, Rgb(0x24, 0x28, 0x3b));
        assert_eq!(p.plate_raised, Rgb(0x29, 0x2e, 0x42));
        assert_eq!(p.bone, Rgb(0xc0, 0xca, 0xf5));
        assert_eq!(p.bone_2, Rgb(0xa9, 0xb1, 0xd6));
        assert_eq!(p.w405, Rgb(0xbb, 0x9a, 0xf7));
        assert_eq!(p.w486, Rgb(0x0d, 0xb9, 0xd7));
        assert_eq!(p.w615, Rgb(0xeb, 0x92, 0x7b));
    }

    #[test]
    fn full_light_palette() {
        let p = palette_from_colors(LIGHT, false).expect("palette");
        assert!(p.light);
        assert_eq!(p.ground, Rgb(0xff, 0xfc, 0xf0));
        assert_eq!(p.bone, Rgb(0x10, 0x0f, 0x0f));
        assert_eq!(p.w656, Rgb(0xd1, 0x4d, 0x41));
        let resolved = crate::palette::resolve_system(p, false, false);
        assert!(resolved.light);
    }

    #[test]
    fn minimal_palette_and_mode_fallbacks() {
        let plain = "accent = \"#89b4fa\"\nbackground = \"#1e1e2e\"\nforeground = \"#ffffff\"\nmuted = \"#2d3450\"\nblue = \"#3366ff\"\nred = \"#ff3355\"\n";
        let p = palette_from_colors(plain, false).expect("palette");
        assert!(!p.light);
        assert_eq!(p.ground, Rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(p.bone_2, Rgb(0xff, 0xff, 0xff));
        assert_eq!(p.w436, Rgb(0x33, 0x66, 0xff));
        // Missing hues keep Default's.
        assert_eq!(p.w546, crate::palette::default_palette(false).w546);
        assert_ne!(p.plate, p.ground);

        let ansi = "background = \"141414\"\nforeground = \"#E4E4E4\"\ncolor2 = \"#3FA266\"\ncolor8 = \"#4A4A4A\"\n";
        let p = palette_from_colors(ansi, false).expect("palette");
        assert_eq!(p.w546, Rgb(0x3f, 0xa2, 0x66));
        assert_eq!(p.rule, Rgb(0x4a, 0x4a, 0x4a));

        // No mode: light.mode file, then background brightness.
        let no_mode = "background = \"#faf4ed\"\nforeground = \"#575279\"\n";
        assert!(palette_from_colors(no_mode, true).unwrap().light);
        assert!(palette_from_colors(no_mode, false).unwrap().light);
        assert!(!palette_from_colors("background = \"#101010\"\n", false).unwrap().light);
        assert!(palette_from_colors("theme_type = \"light\"\nbackground = \"#101010\"\n", false).unwrap().light);

        assert!(palette_from_colors("not toml = [", false).is_none());
        assert!(palette_from_colors("foreground = \"#ffffff\"\n", false).is_none());
    }

    #[test]
    fn system_palettes_keep_contrast() {
        for text in [DARK, LIGHT, "background = \"#ffffff\"\nforeground = \"#000000\"\nmuted = \"#808080\"\n"] {
            let p = palette_from_colors(text, false).unwrap();
            for high_contrast in [false, true] {
                for colorblind in [false, true] {
                    let r = crate::palette::resolve_system(p, high_contrast, colorblind);
                    let surfaces = [r.ground, r.ground_band, r.plate, r.plate_raised];
                    for ink in [r.bone, r.bone_2, r.bone_3] {
                        for surface in surfaces {
                            assert!(crate::palette::contrast(ink, surface) >= 4.5, "{text}");
                        }
                    }
                    for tone in [r.w405, r.w436, r.w486, r.w546, r.w589, r.w615, r.w656] {
                        assert!(crate::palette::contrast(tone, r.ground) >= 4.5, "{text}");
                    }
                }
            }
        }
    }
}
