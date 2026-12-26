//! Built-in colour palettes (Preferences › View › Theme).
//!
//! Each family has a dark and a light variant. Appearance picks the variant;
//! high contrast adjusts surfaces and ink; colour-blind mode replaces the
//! seven signal lines with the Okabe–Ito set, lightened or darkened until
//! they keep 4.5:1 on that variant's ground. Default is the starting palette
//! and matches the colours that used to live only in `tokens.slint`.

use std::sync::Mutex;

/// `#RRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(self) -> [u8; 3] {
        [self.0, self.1, self.2]
    }

    pub fn css(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

/// One resolved palette, ready to paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub light: bool,
    pub ground: Rgb,
    pub ground_band: Rgb,
    pub plate: Rgb,
    pub plate_raised: Rgb,
    pub rule: Rgb,
    pub rule_strong: Rgb,
    pub bone: Rgb,
    pub bone_2: Rgb,
    pub bone_3: Rgb,
    pub w405: Rgb,
    pub w436: Rgb,
    pub w486: Rgb,
    pub w546: Rgb,
    pub w589: Rgb,
    pub w615: Rgb,
    pub w656: Rgb,
    pub wave_low: Rgb,
    pub wave_mid: Rgb,
    pub wave_high: Rgb,
}

/// Theme ids, in the order Preferences lists them. "system" follows the
/// desktop's own theme (Omarchy's active palette) and repaints when it changes.
pub const IDS: [&str; 13] = [
    "default",
    "system",
    "tokyo-night",
    "nord",
    "gruvbox",
    "catppuccin",
    "solarized",
    "darcula",
    "monokai",
    "one-dark",
    "kanagawa",
    "everforest",
    "ristretto",
];

/// Display names. Proper names stay untranslated.
pub const NAMES: [&str; 13] = [
    "Default",
    "System",
    "Tokyo Night",
    "Nord",
    "Gruvbox",
    "Catppuccin",
    "Solarized",
    "Darcula",
    "Monokai",
    "One Dark",
    "Kanagawa",
    "Everforest",
    "Ristretto",
];

pub const DEFAULT: &str = "default";

static ACTIVE: Mutex<Palette> = Mutex::new(DEFAULT_DARK);

/// The palette the renderer is drawing with.
pub fn active() -> Palette {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Remembers the palette for the waveform renderer and the ground texture.
/// Returns true when the colours changed.
pub fn set_active(palette: Palette) -> bool {
    let mut slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if *slot == palette {
        return false;
    }
    *slot = palette;
    true
}

/// Unknown ids fall back to Default. "instrument" is the earlier name of Default.
pub fn canonical(id: &str) -> &'static str {
    if id == "instrument" {
        return DEFAULT;
    }
    IDS.iter().copied().find(|known| *known == id).unwrap_or(DEFAULT)
}

pub fn index_of(id: &str) -> usize {
    IDS.iter().position(|known| *known == canonical(id)).unwrap_or(0)
}

/// The Default palette of one appearance, before contrast adjustments.
pub(crate) fn default_palette(light: bool) -> Palette {
    if light { DEFAULT_LIGHT } else { DEFAULT_DARK }
}

/// Resolves a stored theme id for the current appearance switches.
/// "system" is the active Omarchy palette, whose own mode decides whether
/// the result is light; without an Omarchy palette it is Default in the
/// appearance's variant.
pub fn resolve(id: &str, light: bool, high_contrast: bool, colorblind: bool) -> Palette {
    let id = canonical(id);
    if id == "system"
        && let Some(system) = crate::system_theme::current()
    {
        return resolve_system(system, high_contrast, colorblind);
    }
    // No Omarchy palette: System is exactly Default.
    let id = if id == "system" { DEFAULT } else { id };
    let palette = base(id, light);
    finish(id, palette, light, high_contrast, colorblind)
}

/// An Omarchy palette through the same contrast and colour-blind pipeline
/// as the built-in palettes, in the mode Omarchy gives it.
pub(crate) fn resolve_system(palette: Palette, high_contrast: bool, colorblind: bool) -> Palette {
    let light = palette.light;
    finish("system", palette, light, high_contrast, colorblind)
}

fn finish(id: &str, mut palette: Palette, light: bool, high_contrast: bool, colorblind: bool) -> Palette {
    if high_contrast {
        palette = if id == "default" {
            default_contrast(light)
        } else {
            contrast_variant(palette)
        };
    }
    let surfaces = [
        palette.ground,
        palette.ground_band,
        palette.plate,
        palette.plate_raised,
    ];
    palette.bone = ensure_ink(palette.bone, &surfaces, light);
    palette.bone_2 = ensure_ink(palette.bone_2, &surfaces, light);
    palette.bone_3 = ensure_ink(palette.bone_3, &surfaces, light);
    if colorblind {
        let cb = if light { CB_LIGHT } else { CB_DARK };
        palette.w405 = ensure_tone(cb[0], palette.ground, light);
        palette.w436 = ensure_tone(cb[1], palette.ground, light);
        palette.w486 = ensure_tone(cb[2], palette.ground, light);
        palette.w546 = ensure_tone(cb[3], palette.ground, light);
        palette.w589 = ensure_tone(cb[4], palette.ground, light);
        palette.w615 = ensure_tone(cb[5], palette.ground, light);
        palette.w656 = ensure_tone(cb[6], palette.ground, light);
    } else {
        palette.w405 = ensure_tone(palette.w405, palette.ground, light);
        palette.w436 = ensure_tone(palette.w436, palette.ground, light);
        palette.w486 = ensure_tone(palette.w486, palette.ground, light);
        palette.w546 = ensure_tone(palette.w546, palette.ground, light);
        palette.w589 = ensure_tone(palette.w589, palette.ground, light);
        palette.w615 = ensure_tone(palette.w615, palette.ground, light);
        palette.w656 = ensure_tone(palette.w656, palette.ground, light);
    }
    if id != "default" {
        palette.wave_low = palette.w405;
        palette.wave_mid = palette.w486;
        palette.wave_high = palette.w589;
    }
    palette.light = light;
    palette
}

/// Paints one window's theme tokens.
pub fn paint(theme: &crate::Theme<'_>, settings: &crate::settings::ViewSettings) {
    // System theme: Omarchy's mode decides light or dark instead of
    // Appearance. Set before reading the light flag, which depends on it.
    let system = if canonical(&settings.theme) == "system" {
        crate::system_theme::current()
    } else {
        None
    };
    theme.set_system_theme(system.is_some());
    theme.set_system_light(system.is_some_and(|p| p.light));
    let palette = resolve(
        &settings.theme,
        theme.get_light(),
        settings.high_contrast,
        settings.colorblind_safe,
    );
    let c = |rgb: Rgb| slint::Color::from_rgb_u8(rgb.0, rgb.1, rgb.2);
    theme.set_ground(c(palette.ground));
    theme.set_ground_band(c(palette.ground_band));
    theme.set_plate(c(palette.plate));
    theme.set_plate_raised(c(palette.plate_raised));
    theme.set_rule(c(palette.rule));
    theme.set_rule_strong(c(palette.rule_strong));
    theme.set_bone(c(palette.bone));
    theme.set_bone_2(c(palette.bone_2));
    theme.set_bone_3(c(palette.bone_3));
    theme.set_w405(c(palette.w405));
    theme.set_w436(c(palette.w436));
    theme.set_w486(c(palette.w486));
    theme.set_w546(c(palette.w546));
    theme.set_w589(c(palette.w589));
    theme.set_w615(c(palette.w615));
    theme.set_w656(c(palette.w656));
}

const fn rgb(hex: u32) -> Rgb {
    Rgb(((hex >> 16) & 0xff) as u8, ((hex >> 8) & 0xff) as u8, (hex & 0xff) as u8)
}

const BLACK: Rgb = rgb(0x000000);
const WHITE: Rgb = rgb(0xFFFFFF);

/// Okabe–Ito, dark appearance. 436 nm has no colour-blind variant.
const CB_DARK: [Rgb; 7] = [
    rgb(0xCC79A7),
    rgb(0x7C83FF),
    rgb(0x56B4E9),
    rgb(0x009E73),
    rgb(0xF0E442),
    rgb(0xE69F00),
    rgb(0xD55E00),
];
/// Okabe–Ito, light appearance.
const CB_LIGHT: [Rgb; 7] = [
    rgb(0xA8467E),
    rgb(0x4F56D6),
    rgb(0x0A6EA8),
    rgb(0x007A57),
    rgb(0x776A00),
    rgb(0x935D00),
    rgb(0xB34E00),
];

const DEFAULT_DARK: Palette = Palette {
    light: false,
    ground: rgb(0x151514),
    ground_band: rgb(0x1A1A19),
    plate: rgb(0x262624),
    plate_raised: rgb(0x32322F),
    rule: rgb(0x33322F),
    rule_strong: rgb(0x4B4A46),
    bone: rgb(0xE6E0D2),
    bone_2: rgb(0xBDB7AA),
    bone_3: rgb(0xA29C90),
    w405: rgb(0x9B7BFF),
    w436: rgb(0x7C83FF),
    w486: rgb(0x4FB8F0),
    w546: rgb(0x82D16B),
    w589: rgb(0xF5CE4A),
    w615: rgb(0xF39047),
    w656: rgb(0xEF5A5A),
    wave_low: rgb(0x8B6CFF),
    wave_mid: rgb(0x2FC4B2),
    wave_high: rgb(0xF5CE4A),
};

const DEFAULT_LIGHT: Palette = Palette {
    light: true,
    ground: rgb(0xF3F0E8),
    ground_band: rgb(0xE9E5DA),
    plate: rgb(0xE4E0D4),
    plate_raised: rgb(0xD8D3C5),
    rule: rgb(0xCAC5B8),
    rule_strong: rgb(0xA39E91),
    bone: rgb(0x1D1C1A),
    bone_2: rgb(0x4A4740),
    bone_3: rgb(0x5E5A53),
    w405: rgb(0x6A4BD8),
    w436: rgb(0x4F56D6),
    w486: rgb(0x1A72A6),
    w546: rgb(0x2E7A1F),
    w589: rgb(0x856300),
    w615: rgb(0xA54E0E),
    w656: rgb(0xC23434),
    wave_low: rgb(0x5B3FC8),
    wave_mid: rgb(0x0E8A7D),
    wave_high: rgb(0xB08410),
};

fn default_contrast(light: bool) -> Palette {
    if light {
        Palette {
            ground: rgb(0xFAF9F5),
            ground_band: rgb(0xF2F0E9),
            plate: rgb(0xECE9E0),
            plate_raised: rgb(0xE0DCD0),
            rule: rgb(0x8A857A),
            rule_strong: rgb(0x6A665E),
            bone: rgb(0x000000),
            bone_2: rgb(0x26241F),
            bone_3: rgb(0x45423C),
            ..DEFAULT_LIGHT
        }
    } else {
        Palette {
            ground: rgb(0x0B0B0B),
            ground_band: rgb(0x121212),
            plate: rgb(0x1C1C1B),
            plate_raised: rgb(0x32322F),
            rule: rgb(0x4B4A46),
            rule_strong: rgb(0x4B4A46),
            bone: rgb(0xFFFFFF),
            bone_2: rgb(0xE6E0D2),
            bone_3: rgb(0xB7B1A4),
            ..DEFAULT_DARK
        }
    }
}

fn base(id: &str, light: bool) -> Palette {
    match (id, light) {
        ("tokyo-night", false) => tokyo(false),
        ("tokyo-night", true) => tokyo(true),
        ("nord", false) => nord(false),
        ("nord", true) => nord(true),
        ("gruvbox", false) => gruvbox(false),
        ("gruvbox", true) => gruvbox(true),
        ("catppuccin", false) => catppuccin(false),
        ("catppuccin", true) => catppuccin(true),
        ("solarized", false) => solarized(false),
        ("solarized", true) => solarized(true),
        ("darcula", false) => darcula(false),
        ("darcula", true) => darcula(true),
        ("monokai", false) => monokai(false),
        ("monokai", true) => monokai(true),
        ("one-dark", false) => one_dark(false),
        ("one-dark", true) => one_dark(true),
        ("kanagawa", false) => kanagawa(false),
        ("kanagawa", true) => kanagawa(true),
        ("everforest", false) => everforest(false),
        ("everforest", true) => everforest(true),
        ("ristretto", false) => ristretto(false),
        ("ristretto", true) => ristretto(true),
        (_, true) => DEFAULT_LIGHT,
        (_, false) => DEFAULT_DARK,
    }
}

fn tokyo(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xE1E2E7),
            ground_band: rgb(0xD5D6DB),
            plate: rgb(0xC8C9D1),
            plate_raised: rgb(0xB8BAC6),
            rule: rgb(0xA8ABB8),
            rule_strong: rgb(0x8B90A0),
            bone: rgb(0x343B58),
            bone_2: rgb(0x444964),
            bone_3: rgb(0x454A5E),
            w405: rgb(0x7847BD),
            w436: rgb(0x34548A),
            w486: rgb(0x006C91),
            w546: rgb(0x526C35),
            w589: rgb(0x7C6037),
            w615: rgb(0x965027),
            w656: rgb(0x8C4351),
            wave_low: rgb(0x7847BD),
            wave_mid: rgb(0x006C91),
            wave_high: rgb(0x7C6037),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x1A1B26),
            ground_band: rgb(0x16161E),
            plate: rgb(0x24283B),
            plate_raised: rgb(0x292E42),
            rule: rgb(0x3B4261),
            rule_strong: rgb(0x545C7E),
            bone: rgb(0xC0CAF5),
            bone_2: rgb(0xA9B1D6),
            bone_3: rgb(0x9AA5CE),
            w405: rgb(0xBB9AF7),
            w436: rgb(0x7AA2F7),
            w486: rgb(0x7DCFFF),
            w546: rgb(0x9ECE6A),
            w589: rgb(0xE0AF68),
            w615: rgb(0xFF9E64),
            w656: rgb(0xF7768E),
            wave_low: rgb(0xBB9AF7),
            wave_mid: rgb(0x7DCFFF),
            wave_high: rgb(0xE0AF68),
        }
    }
}

fn nord(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xECEFF4),
            ground_band: rgb(0xE5E9F0),
            plate: rgb(0xD8DEE9),
            plate_raised: rgb(0xC9D0DC),
            rule: rgb(0xB8C0CE),
            rule_strong: rgb(0x9AA3B2),
            bone: rgb(0x2E3440),
            bone_2: rgb(0x3B4252),
            bone_3: rgb(0x4C566A),
            w405: rgb(0x7A5274),
            w436: rgb(0x4C6A8A),
            w486: rgb(0x3D6F80),
            w546: rgb(0x4F6B3C),
            w589: rgb(0x7A6230),
            w615: rgb(0x8A4E38),
            w656: rgb(0x8F3D46),
            wave_low: rgb(0x7A5274),
            wave_mid: rgb(0x3D6F80),
            wave_high: rgb(0x7A6230),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x2E3440),
            ground_band: rgb(0x3B4252),
            plate: rgb(0x434C5E),
            plate_raised: rgb(0x4C566A),
            rule: rgb(0x4C566A),
            rule_strong: rgb(0x616E84),
            bone: rgb(0xECEFF4),
            bone_2: rgb(0xE5E9F0),
            bone_3: rgb(0xD8DEE9),
            w405: rgb(0xB691AF),
            w436: rgb(0x81A1C1),
            w486: rgb(0x88C0D0),
            w546: rgb(0xA3BE8C),
            w589: rgb(0xEBCB8B),
            w615: rgb(0xD18B74),
            w656: rgb(0xCF8990),
            wave_low: rgb(0xB691AF),
            wave_mid: rgb(0x88C0D0),
            wave_high: rgb(0xEBCB8B),
        }
    }
}

fn gruvbox(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xFBF1C7),
            ground_band: rgb(0xF2E5BC),
            plate: rgb(0xEBDBB2),
            plate_raised: rgb(0xD5C4A1),
            rule: rgb(0xC8B48E),
            rule_strong: rgb(0xA89984),
            bone: rgb(0x3C3836),
            bone_2: rgb(0x504945),
            bone_3: rgb(0x59514A),
            w405: rgb(0x8F3F71),
            w436: rgb(0x076678),
            w486: rgb(0x417856),
            w546: rgb(0x75700D),
            w589: rgb(0x976211),
            w615: rgb(0xAF3A03),
            w656: rgb(0x9D0006),
            wave_low: rgb(0x8F3F71),
            wave_mid: rgb(0x417856),
            wave_high: rgb(0x976211),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x282828),
            ground_band: rgb(0x1D2021),
            plate: rgb(0x3C3836),
            plate_raised: rgb(0x504945),
            rule: rgb(0x504945),
            rule_strong: rgb(0x665C54),
            bone: rgb(0xEBDBB2),
            bone_2: rgb(0xD5C4A1),
            bone_3: rgb(0xC6B9A1),
            w405: rgb(0xD3869B),
            w436: rgb(0x83A598),
            w486: rgb(0x8EC07C),
            w546: rgb(0xB8BB26),
            w589: rgb(0xFABD2F),
            w615: rgb(0xFE8019),
            w656: rgb(0xFB5541),
            wave_low: rgb(0xD3869B),
            wave_mid: rgb(0x8EC07C),
            wave_high: rgb(0xFABD2F),
        }
    }
}

fn catppuccin(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xEFF1F5),
            ground_band: rgb(0xE6E9EF),
            plate: rgb(0xDCE0E8),
            plate_raised: rgb(0xCCD0DA),
            rule: rgb(0xBCC0CC),
            rule_strong: rgb(0x9CA0B0),
            bone: rgb(0x4C4F69),
            bone_2: rgb(0x55586E),
            bone_3: rgb(0x565869),
            w405: rgb(0x8839EF),
            w436: rgb(0x5766C0),
            w486: rgb(0x0375A3),
            w546: rgb(0x327D22),
            w589: rgb(0x996114),
            w615: rgb(0xBB4A08),
            w656: rgb(0xD20F39),
            wave_low: rgb(0x8839EF),
            wave_mid: rgb(0x0375A3),
            wave_high: rgb(0x996114),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x1E1E2E),
            ground_band: rgb(0x181825),
            plate: rgb(0x313244),
            plate_raised: rgb(0x45475A),
            rule: rgb(0x45475A),
            rule_strong: rgb(0x585B70),
            bone: rgb(0xCDD6F4),
            bone_2: rgb(0xBAC2DE),
            bone_3: rgb(0xB0B6CE),
            w405: rgb(0xCBA6F7),
            w436: rgb(0xB4BEFE),
            w486: rgb(0x89DCEB),
            w546: rgb(0xA6E3A1),
            w589: rgb(0xF9E2AF),
            w615: rgb(0xFAB387),
            w656: rgb(0xF38BA8),
            wave_low: rgb(0xCBA6F7),
            wave_mid: rgb(0x89DCEB),
            wave_high: rgb(0xF9E2AF),
        }
    }
}

fn solarized(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xFDF6E3),
            ground_band: rgb(0xEEE8D5),
            plate: rgb(0xE4DCC4),
            plate_raised: rgb(0xD6CDB4),
            rule: rgb(0xC9BFA6),
            rule_strong: rgb(0xA89F88),
            bone: rgb(0x073642),
            bone_2: rgb(0x3E4E54),
            bone_3: rgb(0x4A5A60),
            w405: rgb(0x656AB7),
            w436: rgb(0x2076B2),
            w486: rgb(0x217D76),
            w546: rgb(0x687800),
            w589: rgb(0x8E6C00),
            w615: rgb(0xC44815),
            w656: rgb(0xD4302D),
            wave_low: rgb(0x656AB7),
            wave_mid: rgb(0x217D76),
            wave_high: rgb(0x8E6C00),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x002B36),
            ground_band: rgb(0x073642),
            plate: rgb(0x0A4450),
            plate_raised: rgb(0x164854),
            rule: rgb(0x164854),
            rule_strong: rgb(0x2A6570),
            bone: rgb(0xEEE8D5),
            bone_2: rgb(0xB7C2C2),
            bone_3: rgb(0xA4B1B2),
            w405: rgb(0x8488CD),
            w436: rgb(0x3794D5),
            w486: rgb(0x2AA198),
            w546: rgb(0x859900),
            w589: rgb(0xB58900),
            w615: rgb(0xD67248),
            w656: rgb(0xE56563),
            wave_low: rgb(0x8488CD),
            wave_mid: rgb(0x2AA198),
            wave_high: rgb(0xB58900),
        }
    }
}

fn darcula(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xF2F2F2),
            ground_band: rgb(0xE8E8E8),
            plate: rgb(0xDEDEDE),
            plate_raised: rgb(0xD2D2D2),
            rule: rgb(0xC4C4C4),
            rule_strong: rgb(0xA6A6A6),
            bone: rgb(0x2B2B2B),
            bone_2: rgb(0x3C3F41),
            bone_3: rgb(0x55585A),
            w405: rgb(0x6E4F86),
            w436: rgb(0x3D6A8A),
            w486: rgb(0x1F6E6E),
            w546: rgb(0x3F6A32),
            w589: rgb(0x6E6A16),
            w615: rgb(0x8A4E1C),
            w656: rgb(0xA33A38),
            wave_low: rgb(0x6E4F86),
            wave_mid: rgb(0x1F6E6E),
            wave_high: rgb(0x6E6A16),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x2B2B2B),
            ground_band: rgb(0x313335),
            plate: rgb(0x3C3F41),
            plate_raised: rgb(0x404346),
            rule: rgb(0x45494C),
            rule_strong: rgb(0x606366),
            bone: rgb(0xA9B7C6),
            bone_2: rgb(0x9AABB8),
            bone_3: rgb(0x9AA8B6),
            w405: rgb(0x9876AA),
            w436: rgb(0x6897BB),
            w486: rgb(0x299999),
            w546: rgb(0x6A8759),
            w589: rgb(0xBBB529),
            w615: rgb(0xCC7832),
            w656: rgb(0xFF6B68),
            wave_low: rgb(0x9876AA),
            wave_mid: rgb(0x299999),
            wave_high: rgb(0xBBB529),
        }
    }
}

fn monokai(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xF8F8F2),
            ground_band: rgb(0xEEEEE4),
            plate: rgb(0xE4E4D8),
            plate_raised: rgb(0xD8D8CC),
            rule: rgb(0xC8C8BC),
            rule_strong: rgb(0xA8A89C),
            bone: rgb(0x272822),
            bone_2: rgb(0x3E3D32),
            bone_3: rgb(0x555448),
            w405: rgb(0x6B3FA0),
            w436: rgb(0x1A6E86),
            w486: rgb(0x1A7A8C),
            w546: rgb(0x4A7A10),
            w589: rgb(0x6E6814),
            w615: rgb(0xA85A08),
            w656: rgb(0xC41050),
            wave_low: rgb(0x6B3FA0),
            wave_mid: rgb(0x1A7A8C),
            wave_high: rgb(0x6E6814),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x272822),
            ground_band: rgb(0x1E1F1C),
            plate: rgb(0x3E3D32),
            plate_raised: rgb(0x49483E),
            rule: rgb(0x49483E),
            rule_strong: rgb(0x75715E),
            bone: rgb(0xF8F8F2),
            bone_2: rgb(0xCFCFC2),
            bone_3: rgb(0xB6B6AA),
            w405: rgb(0xAE81FF),
            w436: rgb(0x66D9EF),
            w486: rgb(0x66D9EF),
            w546: rgb(0xA6E22E),
            w589: rgb(0xE6DB74),
            w615: rgb(0xFD971F),
            w656: rgb(0xF92672),
            wave_low: rgb(0xAE81FF),
            wave_mid: rgb(0x66D9EF),
            wave_high: rgb(0xE6DB74),
        }
    }
}

fn one_dark(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xFAFAFA),
            ground_band: rgb(0xF0F0F0),
            plate: rgb(0xEAEAEB),
            plate_raised: rgb(0xE0E0E2),
            rule: rgb(0xD0D0D2),
            rule_strong: rgb(0xA0A1A7),
            bone: rgb(0x383A42),
            bone_2: rgb(0x4A4C54),
            bone_3: rgb(0x5C5E66),
            w405: rgb(0xA626A4),
            w436: rgb(0x4078F2),
            w486: rgb(0x0184BC),
            w546: rgb(0x50A14F),
            w589: rgb(0xC18401),
            w615: rgb(0x986801),
            w656: rgb(0xE45649),
            wave_low: rgb(0xA626A4),
            wave_mid: rgb(0x0184BC),
            wave_high: rgb(0xC18401),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x282C34),
            ground_band: rgb(0x21252B),
            plate: rgb(0x2F343E),
            plate_raised: rgb(0x3B414D),
            rule: rgb(0x3E4451),
            rule_strong: rgb(0x4B5263),
            bone: rgb(0xABB2BF),
            bone_2: rgb(0x9DA5B4),
            bone_3: rgb(0xA4ADBA),
            w405: rgb(0xC678DD),
            w436: rgb(0x61AFEF),
            w486: rgb(0x56B6C2),
            w546: rgb(0x98C379),
            w589: rgb(0xE5C07B),
            w615: rgb(0xD19A66),
            w656: rgb(0xE06C75),
            wave_low: rgb(0xC678DD),
            wave_mid: rgb(0x56B6C2),
            wave_high: rgb(0xE5C07B),
        }
    }
}

fn kanagawa(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xF2ECBC),
            ground_band: rgb(0xE5DDB0),
            plate: rgb(0xDCD5AC),
            plate_raised: rgb(0xD5CEA3),
            rule: rgb(0xC9C196),
            rule_strong: rgb(0xA39C78),
            bone: rgb(0x545464),
            bone_2: rgb(0x43436C),
            bone_3: rgb(0x565664),
            w405: rgb(0x624C83),
            w436: rgb(0x4D699B),
            w486: rgb(0x597B75),
            w546: rgb(0x6F894E),
            w589: rgb(0x77713F),
            w615: rgb(0xCC6D00),
            w656: rgb(0xC84053),
            wave_low: rgb(0x624C83),
            wave_mid: rgb(0x597B75),
            wave_high: rgb(0x77713F),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x1F1F28),
            ground_band: rgb(0x16161D),
            plate: rgb(0x2A2A37),
            plate_raised: rgb(0x363646),
            rule: rgb(0x363646),
            rule_strong: rgb(0x54546D),
            bone: rgb(0xDCD7BA),
            bone_2: rgb(0xC8C093),
            bone_3: rgb(0xB0AA90),
            w405: rgb(0x957FB8),
            w436: rgb(0x7E9CD8),
            w486: rgb(0x7AA89F),
            w546: rgb(0x98BB6C),
            w589: rgb(0xE6C384),
            w615: rgb(0xFFA066),
            w656: rgb(0xE46876),
            wave_low: rgb(0x957FB8),
            wave_mid: rgb(0x7AA89F),
            wave_high: rgb(0xE6C384),
        }
    }
}

fn everforest(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xFDF6E3),
            ground_band: rgb(0xF4F0D9),
            plate: rgb(0xEFEBD4),
            plate_raised: rgb(0xE6E2CC),
            rule: rgb(0xE0DCC7),
            rule_strong: rgb(0xBDC3AF),
            bone: rgb(0x5C6A72),
            bone_2: rgb(0x4A565C),
            bone_3: rgb(0x4E5A60),
            w405: rgb(0xDF69BA),
            w436: rgb(0x3A94C5),
            w486: rgb(0x35A77C),
            w546: rgb(0x8DA101),
            w589: rgb(0xDFA000),
            w615: rgb(0xF57D26),
            w656: rgb(0xF85552),
            wave_low: rgb(0xDF69BA),
            wave_mid: rgb(0x35A77C),
            wave_high: rgb(0xDFA000),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x2D353B),
            ground_band: rgb(0x232A2E),
            plate: rgb(0x343F44),
            plate_raised: rgb(0x3D484D),
            rule: rgb(0x475258),
            rule_strong: rgb(0x4F585E),
            bone: rgb(0xD3C6AA),
            bone_2: rgb(0xB7C4B8),
            bone_3: rgb(0xAEB8B0),
            w405: rgb(0xD699B6),
            w436: rgb(0x7FBBB3),
            w486: rgb(0x83C092),
            w546: rgb(0xA7C080),
            w589: rgb(0xDBBC7F),
            w615: rgb(0xE69875),
            w656: rgb(0xE67E80),
            wave_low: rgb(0xD699B6),
            wave_mid: rgb(0x83C092),
            wave_high: rgb(0xDBBC7F),
        }
    }
}

fn ristretto(light: bool) -> Palette {
    if light {
        Palette {
            light: true,
            ground: rgb(0xFFF6F7),
            ground_band: rgb(0xF6EEEE),
            plate: rgb(0xEDE4E5),
            plate_raised: rgb(0xE2D6D8),
            rule: rgb(0xD4C6C8),
            rule_strong: rgb(0xB5A4A6),
            bone: rgb(0x2C2525),
            bone_2: rgb(0x403838),
            bone_3: rgb(0x5B5353),
            w405: rgb(0x5C5EAE),
            w436: rgb(0x2A7A78),
            w486: rgb(0x2A7A78),
            w546: rgb(0x4A7A28),
            w589: rgb(0x8A6A18),
            w615: rgb(0xA85A38),
            w656: rgb(0xC43A58),
            wave_low: rgb(0x5C5EAE),
            wave_mid: rgb(0x2A7A78),
            wave_high: rgb(0x8A6A18),
        }
    } else {
        Palette {
            light: false,
            ground: rgb(0x2C2525),
            ground_band: rgb(0x211C1C),
            plate: rgb(0x372F30),
            plate_raised: rgb(0x403838),
            rule: rgb(0x5B5353),
            rule_strong: rgb(0x72696A),
            bone: rgb(0xFFF1F3),
            bone_2: rgb(0xE6D9DB),
            bone_3: rgb(0xC3B7B8),
            w405: rgb(0xA8A9EB),
            w436: rgb(0x85DACC),
            w486: rgb(0x85DACC),
            w546: rgb(0xADDA78),
            w589: rgb(0xF9CC6C),
            w615: rgb(0xF38D70),
            w656: rgb(0xFD6883),
            wave_low: rgb(0xA8A9EB),
            wave_mid: rgb(0x85DACC),
            wave_high: rgb(0xF9CC6C),
        }
    }
}

fn contrast_variant(base: Palette) -> Palette {
    let mut palette = base;
    if base.light {
        palette.ground = mix(base.ground, WHITE, 0.45);
        palette.ground_band = mix(base.ground_band, WHITE, 0.30);
        palette.plate = mix(base.plate, WHITE, 0.22);
        palette.plate_raised = mix(base.plate_raised, WHITE, 0.12);
        palette.rule = mix(base.rule, BLACK, 0.35);
        palette.rule_strong = mix(base.rule_strong, BLACK, 0.45);
        palette.bone = BLACK;
        palette.bone_2 = mix(base.bone_2, BLACK, 0.40);
        palette.bone_3 = mix(base.bone_3, BLACK, 0.30);
    } else {
        palette.ground = mix(base.ground, BLACK, 0.45);
        palette.ground_band = mix(base.ground_band, BLACK, 0.30);
        palette.plate = mix(base.plate, BLACK, 0.22);
        palette.plate_raised = mix(base.plate_raised, BLACK, 0.12);
        palette.rule = mix(base.rule, WHITE, 0.35);
        palette.rule_strong = mix(base.rule_strong, WHITE, 0.45);
        palette.bone = WHITE;
        palette.bone_2 = mix(base.bone_2, WHITE, 0.40);
        palette.bone_3 = mix(base.bone_3, WHITE, 0.30);
    }
    palette
}

fn ensure_ink(ink: Rgb, surfaces: &[Rgb], light: bool) -> Rgb {
    let target = if light { BLACK } else { WHITE };
    ensure(ink, target, |candidate| {
        surfaces.iter().all(|surface| contrast(candidate, *surface) >= 4.5)
    })
}

fn ensure_tone(tone: Rgb, ground: Rgb, light: bool) -> Rgb {
    let target = if light { BLACK } else { WHITE };
    ensure(tone, target, |candidate| contrast(candidate, ground) >= 4.5)
}

fn ensure(color: Rgb, target: Rgb, ok: impl Fn(Rgb) -> bool) -> Rgb {
    if ok(color) {
        return color;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut best = target;
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        let candidate = mix(color, target, mid);
        if ok(candidate) {
            best = candidate;
            hi = mid;
        } else {
            lo = mid;
        }
    }
    best
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Rgb(ch(a.0, b.0), ch(a.1, b.1), ch(a.2, b.2))
}

fn lin(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(c: Rgb) -> f64 {
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Phrase colour from the active palette. The kind also has a letter.
pub fn phrase_rgb(kind: od_core::PhraseKind) -> Rgb {
    let p = active();
    match kind {
        od_core::PhraseKind::Intro | od_core::PhraseKind::Outro => p.w436,
        od_core::PhraseKind::Up => p.w546,
        od_core::PhraseKind::Down => p.w486,
        od_core::PhraseKind::Chorus => p.w615,
        od_core::PhraseKind::Verse => {
            if p.light {
                p.bone_2
            } else {
                p.bone
            }
        }
        od_core::PhraseKind::Bridge => p.w405,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_theme_falls_back_to_default() {
        assert_eq!(canonical("sepia"), "default");
        assert_eq!(canonical("instrument"), "default");
        assert_eq!(canonical("nord"), "nord");
        assert_eq!(canonical("system"), "system");
        assert_eq!(canonical("kanagawa"), "kanagawa");
        assert_eq!(resolve("nope", false, false, false), resolve("default", false, false, false));
        assert_eq!(resolve("instrument", false, false, false), resolve("default", false, false, false));
    }

    #[test]
    fn default_keeps_the_default_colours() {
        let dark = resolve("default", false, false, false);
        assert_eq!(dark.ground, rgb(0x151514));
        assert_eq!(dark.bone, rgb(0xE6E0D2));
        assert_eq!(dark.wave_low, rgb(0x8B6CFF));
        let light = resolve("default", true, false, false);
        assert_eq!(light.ground, rgb(0xF3F0E8));
        let hc = resolve("default", false, true, false);
        assert_eq!(hc.ground, rgb(0x0B0B0B));
        assert_eq!(hc.bone, rgb(0xFFFFFF));
    }

    #[test]
    fn every_palette_keeps_text_and_signals_readable() {
        let mut problems = vec![];
        for id in IDS {
            for light in [false, true] {
                for high_contrast in [false, true] {
                    for colorblind in [false, true] {
                        let p = resolve(id, light, high_contrast, colorblind);
                        let surfaces = [p.ground, p.ground_band, p.plate, p.plate_raised];
                        for (name, ink) in [("bone", p.bone), ("bone-2", p.bone_2), ("bone-3", p.bone_3)] {
                            for surface in surfaces {
                                let c = contrast(ink, surface);
                                if c < 4.5 {
                                    problems.push(format!(
                                        "{id} light={light} hc={high_contrast} cb={colorblind}: {name} {c:.2}"
                                    ));
                                }
                            }
                        }
                        for (name, tone) in [
                            ("w405", p.w405),
                            ("w436", p.w436),
                            ("w486", p.w486),
                            ("w546", p.w546),
                            ("w589", p.w589),
                            ("w615", p.w615),
                            ("w656", p.w656),
                        ] {
                            let c = contrast(p.ground, tone);
                            if c < 4.5 {
                                problems.push(format!(
                                    "{id} light={light} hc={high_contrast} cb={colorblind}: ground on {name} {c:.2}"
                                ));
                            }
                        }
                        for (name, fill) in [("bone", p.bone), ("bone-2", p.bone_2)] {
                            let c = contrast(p.ground, fill);
                            if c < 4.5 {
                                problems.push(format!(
                                    "{id} light={light} hc={high_contrast} cb={colorblind}: ground on {name} {c:.2}"
                                ));
                            }
                        }
                    }
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
