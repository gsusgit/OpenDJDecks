//! TOML mapping files: schema (`MappingFile`) and compiled form (`Mapping`).
//!
//! The schema is documented in `docs/controller-mappings.md`.

use crate::action::{CrossfaderSide, PadMode, StemPart};
use crate::feedback::{DeckElement, FeedbackTarget, MixerElement};
use crate::hid::{HidDecode, HidField};
use crate::midi::{MidiAddr, MsgKind};
use crate::templates::{ActionTemplate, Natural, parse_action};
use od_core::CueColor;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;
use toml::{Table, Value};

/// Current mapping schema version.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum MappingError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("TOML error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("unsupported schema version {0} (expected {SCHEMA_VERSION})")]
    Schema(u32),
    #[error("unknown action `{0}`")]
    UnknownAction(String),
    #[error("action `{action}`: {msg}")]
    Action { action: String, msg: String },
    #[error("unknown feedback target `{0}`")]
    UnknownTarget(String),
    #[error("{entry}: {msg}")]
    Entry { entry: String, msg: String },
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappingFile {
    pub schema: u32,
    pub device: DeviceSection,
    /// Named channel sets: entry `i` is the wire channel (0..15) of deck slot `i + 1`.
    #[serde(default)]
    pub channels: BTreeMap<String, Vec<u8>>,
    #[serde(default)]
    pub layers: Option<LayerSection>,
    #[serde(default)]
    pub options: Options,
    /// Named colour palettes: velocity value ↔ RGB, for pad colour outputs.
    #[serde(default)]
    pub palettes: BTreeMap<String, Vec<PaletteEntry>>,
    /// Raw messages sent once after connecting.
    #[serde(default)]
    pub init: Vec<RawMessageSpec>,
    /// Raw messages sent periodically while connected.
    #[serde(default)]
    pub keepalive: Vec<KeepaliveSpec>,
    #[serde(default, rename = "input")]
    pub inputs: Vec<InputSpec>,
    #[serde(default, rename = "output")]
    pub outputs: Vec<OutputSpec>,
    /// Controls in the input reports of a USB HID controller (see
    /// [`crate::hid`]). Such a mapping is found by `usb_vendor_id` and
    /// `usb_product_id`.
    #[serde(default, rename = "hid_input")]
    pub hid_inputs: Vec<HidInputSpec>,
    /// Output reports of a USB HID controller (lights), by report ID and
    /// length.
    #[serde(default, rename = "hid_output_report")]
    pub hid_output_reports: Vec<HidOutputReportSpec>,
    /// Lights in those output reports: one byte each.
    #[serde(default, rename = "hid_output")]
    pub hid_outputs: Vec<HidOutputSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSection {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub model: String,
    pub decks: u8,
    /// Optional built-in Rust device module (see `device_module`).
    #[serde(default)]
    pub module: Option<String>,
    #[serde(rename = "match")]
    pub matching: MatchSpec,
    /// Where the message facts came from.
    #[serde(default)]
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSpec {
    /// Case-insensitive substrings of the MIDI port name. Empty for a
    /// controller found over USB HID only.
    pub port_names: Vec<String>,
    #[serde(default)]
    pub usb_vendor_id: Option<u16>,
    #[serde(default)]
    pub usb_product_id: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerMode {
    /// The hardware changes MIDI channel per deck; channel sets name decks
    /// directly and layers only track which deck is active on each side.
    Hardware,
    /// The hardware always sends on the same channel per side; the software
    /// redirects slot `i` to the active deck of side `i`.
    Software,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerSection {
    pub mode: LayerMode,
    /// For each side, the decks it can control. The first entry is active
    /// initially.
    pub sides: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Options {
    pub soft_takeover: bool,
    /// Normalised distance at which a knob picks up the engine value.
    pub takeover_threshold: f32,
    pub jog_ticks_per_revolution: u32,
    pub blink_ms: u32,
    pub blink_fast_ms: u32,
    /// Minimum interval between two messages to the same level output.
    pub meter_interval_ms: u32,
    /// Upper bound of messages emitted per output poll.
    pub max_messages_per_poll: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            soft_takeover: true,
            takeover_threshold: 0.03,
            jog_ticks_per_revolution: 720,
            blink_ms: 500,
            blink_fast_ms: 200,
            meter_interval_ms: 33,
            max_messages_per_poll: 256,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteEntry {
    pub value: u8,
    pub color: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawMessageSpec {
    pub bytes: Vec<u8>,
    #[serde(default)]
    pub verify: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeepaliveSpec {
    pub bytes: Vec<u8>,
    pub interval_ms: u32,
    #[serde(default)]
    pub verify: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ChannelRef {
    Fixed(u8),
    Set(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    Button,
    Absolute,
    Absolute14,
    Relative,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelEncoding {
    /// 64 = no movement, 65 = +1, 63 = -1.
    #[default]
    Offset64,
    /// 1 = +1, 127 = -1.
    TwosComplement,
    /// bit 6 = negative, bits 0..5 = magnitude.
    SignMagnitude,
}

impl RelEncoding {
    pub fn decode(self, v: u8) -> i32 {
        let v = (v & 0x7F) as i32;
        match self {
            RelEncoding::Offset64 => v - 64,
            RelEncoding::TwosComplement => {
                if v >= 64 {
                    v - 128
                } else {
                    v
                }
            }
            RelEncoding::SignMagnitude => {
                if v & 0x40 != 0 {
                    -(v & 0x3F)
                } else {
                    v & 0x3F
                }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpec {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub note: Option<u8>,
    #[serde(default)]
    pub cc: Option<u8>,
    /// LSB controller of a 14-bit pair. Defaults to `cc + 0x20` in `absolute14` mode.
    #[serde(default)]
    pub lsb: Option<u8>,
    pub channel: ChannelRef,
    /// Explicit deck/channel (1-based) for inputs on a fixed channel.
    #[serde(default)]
    pub deck: Option<u8>,
    #[serde(default)]
    pub mode: Option<InputMode>,
    #[serde(default)]
    pub encoding: Option<RelEncoding>,
    pub action: String,
    #[serde(default)]
    pub args: Table,
    #[serde(default)]
    pub repeat: Option<u8>,
    #[serde(default = "one")]
    pub step: u8,
    #[serde(default)]
    pub index_arg: Option<String>,
    #[serde(default)]
    pub index_base: i64,
    /// Software shift condition: only active while shift is (not) held.
    #[serde(default)]
    pub shift: Option<bool>,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub takeover: Option<bool>,
    /// The entry still has to be verified on real hardware.
    #[serde(default)]
    pub verify: bool,
    /// Someone confirmed the entry on a real unit (see
    /// docs/controller-mappings.md, "Hardware status").
    #[serde(default)]
    pub confirmed: bool,
    /// A button the unit also reports in its answer to the `[[init]]`
    /// position request: that report is not a press and is dropped.
    #[serde(default)]
    pub not_in_answer: bool,
}

fn one() -> u8 {
    1
}

/// An output report of a USB HID controller: written whole, report ID
/// first.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidOutputReportSpec {
    /// Report ID.
    pub report: u8,
    /// Bytes written, the report ID included.
    pub size: usize,
}

/// One light in an output report of a USB HID controller: one byte, the
/// same feedback targets and on / off / dim / blink values as `[[output]]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidOutputSpec {
    #[serde(default)]
    pub name: Option<String>,
    /// Report ID (declared in `[[hid_output_report]]`).
    pub report: u8,
    /// Offset of the light's byte, counted with the report ID at 0.
    pub offset: usize,
    pub target: String,
    /// Deck or mixer channel (1-based) of a deck or mixer target.
    #[serde(default)]
    pub deck: Option<u8>,
    #[serde(default)]
    pub args: Table,
    #[serde(default = "full")]
    pub on: u8,
    #[serde(default)]
    pub off: u8,
    #[serde(default)]
    pub dim: Option<u8>,
    /// Value that makes the hardware blink by itself; otherwise blinking is
    /// done in software (between `on` and `off`).
    #[serde(default)]
    pub blink: Option<u8>,
    /// Lit while the target is off (one of two lights for one state).
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub verify: bool,
    #[serde(default)]
    pub confirmed: bool,
}

/// One control in the input reports of a USB HID controller.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HidInputSpec {
    #[serde(default)]
    pub name: Option<String>,
    /// Report ID.
    pub report: u8,
    /// Offset of the control's first byte, counted with the report ID at 0.
    pub byte: usize,
    /// Bytes, read little-endian: 1 (default), 2 or 4.
    #[serde(default = "one")]
    pub size: u8,
    /// Bits of the value that belong to the control (one run of bits);
    /// default all.
    #[serde(default)]
    pub mask: Option<u32>,
    /// Value of a knob or fader at its end (`absolute`); default the
    /// largest value the mask allows.
    #[serde(default)]
    pub range: Option<u32>,
    /// Deck or mixer channel (1-based) of a deck or mixer action.
    #[serde(default)]
    pub deck: Option<u8>,
    /// `button`, `absolute` or `relative` (a counter that wraps around);
    /// default from the action.
    #[serde(default)]
    pub mode: Option<InputMode>,
    pub action: String,
    #[serde(default)]
    pub args: Table,
    #[serde(default)]
    pub shift: Option<bool>,
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub takeover: Option<bool>,
    #[serde(default)]
    pub verify: bool,
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    Led,
    Level,
    Color,
    /// A number as one 7-bit value.
    Value,
    /// A number as a 14-bit MSB/LSB controller pair.
    Value14,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSpec {
    pub target: String,
    #[serde(default)]
    pub note: Option<u8>,
    #[serde(default)]
    pub cc: Option<u8>,
    /// LSB controller of a 14-bit pair; implies `mode = "value14"`. Defaults
    /// to `cc + 0x20` in that mode.
    #[serde(default)]
    pub lsb: Option<u8>,
    pub channel: ChannelRef,
    #[serde(default)]
    pub deck: Option<u8>,
    #[serde(default)]
    pub mode: Option<OutputMode>,
    /// Added to a number before it is sent (`value` / `value14`).
    #[serde(default)]
    pub offset: i32,
    #[serde(default = "full")]
    pub on: u8,
    #[serde(default)]
    pub off: u8,
    #[serde(default)]
    pub dim: Option<u8>,
    /// Value that makes the hardware blink by itself; otherwise blinking is
    /// done in software.
    #[serde(default)]
    pub blink: Option<u8>,
    #[serde(default)]
    pub min: u8,
    #[serde(default = "full")]
    pub max: u8,
    #[serde(default)]
    pub palette: Option<String>,
    #[serde(default)]
    pub args: Table,
    #[serde(default)]
    pub repeat: Option<u8>,
    #[serde(default = "one")]
    pub step: u8,
    #[serde(default)]
    pub index_arg: Option<String>,
    #[serde(default)]
    pub index_base: i64,
    #[serde(default)]
    pub min_interval_ms: Option<u32>,
    #[serde(default)]
    pub verify: bool,
    #[serde(default)]
    pub confirmed: bool,
}

fn full() -> u8 {
    0x7F
}

// ---------------------------------------------------------------------------
// Compiled form
// ---------------------------------------------------------------------------

/// One expanded input binding.
#[derive(Debug, Clone)]
pub struct InputBinding {
    pub name: String,
    pub addr: MidiAddr,
    pub lsb: Option<MidiAddr>,
    pub mode: InputMode,
    pub encoding: RelEncoding,
    /// Deck slot (1-based) the binding is attached to.
    pub slot: Option<u8>,
    pub shift: Option<bool>,
    pub invert: bool,
    pub takeover: bool,
    pub verify: bool,
    pub confirmed: bool,
    pub not_in_answer: bool,
    pub template: Arc<ActionTemplate>,
}

/// One compiled HID input binding.
#[derive(Debug, Clone)]
pub struct HidBinding {
    pub name: String,
    pub field: HidField,
    pub decode: HidDecode,
    /// Deck slot (1-based) the binding is attached to.
    pub slot: Option<u8>,
    pub shift: Option<bool>,
    pub invert: bool,
    pub takeover: bool,
    pub verify: bool,
    pub confirmed: bool,
    pub template: Arc<ActionTemplate>,
}

/// One expanded output binding.
#[derive(Debug, Clone)]
pub struct OutputBinding {
    pub name: String,
    pub target: FeedbackTarget,
    pub addr: MidiAddr,
    /// LSB controller of a `value14` output (sent after `addr`, the MSB).
    pub lsb: Option<MidiAddr>,
    pub mode: OutputMode,
    pub offset: i32,
    pub on: u8,
    pub off: u8,
    pub dim: Option<u8>,
    pub blink: Option<u8>,
    pub min: u8,
    pub max: u8,
    pub palette: Option<Arc<Vec<(CueColor, u8)>>>,
    pub min_interval_ms: u32,
    /// Software layers: only drive the LED while `deck` is active on `side`.
    pub active_when: Option<(u8, u8)>,
    pub verify: bool,
    pub confirmed: bool,
}

/// One compiled HID light.
#[derive(Debug, Clone)]
pub struct HidOutputBinding {
    pub name: String,
    pub target: FeedbackTarget,
    pub report: u8,
    pub offset: usize,
    pub on: u8,
    pub off: u8,
    pub dim: Option<u8>,
    pub blink: Option<u8>,
    pub invert: bool,
    pub verify: bool,
    pub confirmed: bool,
}

/// A compiled, ready-to-use mapping.
#[derive(Debug, Clone)]
pub struct Mapping {
    pub file: MappingFile,
    pub inputs: Vec<InputBinding>,
    pub outputs: Vec<OutputBinding>,
    pub hid_inputs: Vec<HidBinding>,
    pub hid_outputs: Vec<HidOutputBinding>,
    /// Output reports (ID, bytes with the ID) the HID lights are in.
    pub hid_output_reports: Vec<(u8, usize)>,
    input_index: HashMap<MidiAddr, Vec<usize>>,
    output_index: HashMap<FeedbackTarget, Vec<usize>>,
    hid_index: HashMap<u8, Vec<usize>>,
    hid_output_index: HashMap<FeedbackTarget, Vec<usize>>,
}

impl Mapping {
    pub fn from_toml_str(s: &str) -> Result<Self, MappingError> {
        let file: MappingFile = toml::from_str(s)?;
        Self::compile(file)
    }

    pub fn load(path: &Path) -> Result<Self, MappingError> {
        let s = std::fs::read_to_string(path).map_err(|source| MappingError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&s)
    }

    /// Loads every `*.toml` below `dir` (recursively). Errors are returned per file.
    /// The `templates` folder holds guided-setup templates, not mappings, and
    /// is skipped.
    pub fn load_dir(dir: &Path) -> Vec<(PathBuf, Result<Mapping, MappingError>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            entries.sort();
            for p in entries {
                if p.is_dir() {
                    if p.file_name().is_some_and(|n| n == "templates") {
                        continue;
                    }
                    stack.push(p);
                } else if p.extension().is_some_and(|e| e == "toml") {
                    let r = Mapping::load(&p);
                    out.push((p, r));
                }
            }
        }
        out
    }

    pub fn device(&self) -> &DeviceSection {
        &self.file.device
    }

    pub fn options(&self) -> &Options {
        &self.file.options
    }

    /// Input bindings listening on `addr` (MSB or LSB of 14-bit pairs included).
    pub fn inputs_at(&self, addr: MidiAddr) -> &[usize] {
        self.input_index
            .get(&addr)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// HID input bindings that read report `report`.
    pub fn hid_inputs_in(&self, report: u8) -> &[usize] {
        self.hid_index
            .get(&report)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Whether the controller is read over USB HID (the mapping has
    /// `[[hid_input]]` entries and names its USB IDs).
    pub fn is_hid(&self) -> bool {
        let m = &self.file.device.matching;
        !self.hid_inputs.is_empty() && m.usb_vendor_id.is_some() && m.usb_product_id.is_some()
    }

    /// HID lights showing `target`.
    pub fn hid_outputs_for(&self, target: &FeedbackTarget) -> &[usize] {
        self.hid_output_index
            .get(target)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn outputs_for(&self, target: &FeedbackTarget) -> &[usize] {
        self.output_index
            .get(target)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The mapping for a MIDI input port: the one assigned to the port by
    /// name (a controller given to the lights, say), else the first whose
    /// port names match.
    pub fn for_port<'a>(
        mappings: &'a [Arc<Mapping>],
        assigned: &[(String, String)],
        port: &str,
    ) -> Option<&'a Arc<Mapping>> {
        if let Some((_, id)) = assigned.iter().find(|(p, _)| p == port)
            && let Some(m) = mappings.iter().find(|m| m.device().id == *id)
        {
            return Some(m);
        }
        mappings.iter().find(|m| m.matches_port(port))
    }

    /// Does a MIDI port name match this mapping?
    pub fn matches_port(&self, port_name: &str) -> bool {
        let p = port_name.to_lowercase();
        self.file
            .device
            .matching
            .port_names
            .iter()
            .any(|n| p.contains(&n.to_lowercase()))
    }

    /// Does a USB VID/PID pair match this mapping (if it declares one)?
    pub fn matches_usb(&self, vid: u16, pid: u16) -> bool {
        let m = &self.file.device.matching;
        m.usb_vendor_id == Some(vid) && m.usb_product_id == Some(pid)
    }

    /// Entries flagged `verify = true`, as (kind, name).
    pub fn unverified(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .inputs
            .iter()
            .filter(|b| b.verify)
            .map(|b| format!("in  {} [{}]", b.name, b.addr))
            .chain(
                self.outputs
                    .iter()
                    .filter(|b| b.verify)
                    .map(|b| format!("out {} [{}]", b.name, b.addr)),
            )
            .chain(self.hid_inputs.iter().filter(|b| b.verify).map(|b| {
                format!(
                    "hid {} [report 0x{:02X} byte 0x{:02X} mask 0x{:X}]",
                    b.name, b.field.report, b.field.byte, b.field.mask
                )
            }))
            .chain(self.hid_outputs.iter().filter(|b| b.verify).map(|b| {
                format!(
                    "hid out {} [report 0x{:02X} byte 0x{:02X}]",
                    b.name, b.report, b.offset
                )
            }))
            .collect();
        v.dedup();
        v
    }

    pub fn compile(file: MappingFile) -> Result<Self, MappingError> {
        if file.schema != SCHEMA_VERSION {
            return Err(MappingError::Schema(file.schema));
        }
        let palettes: HashMap<String, Arc<Vec<(CueColor, u8)>>> = file
            .palettes
            .iter()
            .map(|(name, entries)| {
                let v = entries
                    .iter()
                    .map(|e| {
                        CueColor::from_hex(&e.color)
                            .map(|c| (c, e.value))
                            .ok_or_else(|| MappingError::Entry {
                                entry: format!("palette {name}"),
                                msg: format!("bad colour `{}`", e.color),
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((name.clone(), Arc::new(v)))
            })
            .collect::<Result<_, MappingError>>()?;

        if let Some(l) = &file.layers
            && l.sides.iter().any(|s| s.is_empty())
        {
            return Err(MappingError::Entry {
                entry: "layers".into(),
                msg: "every side needs at least one deck".into(),
            });
        }
        let software_layers = file
            .layers
            .as_ref()
            .filter(|l| l.mode == LayerMode::Software)
            .cloned();

        let mut inputs = Vec::new();
        for (n, spec) in file.inputs.iter().enumerate() {
            let entry = spec
                .name
                .clone()
                .unwrap_or_else(|| format!("input #{n} ({})", spec.action));
            let err = |msg: String| MappingError::Entry {
                entry: entry.clone(),
                msg,
            };
            let (kind, base) = match (spec.note, spec.cc) {
                (Some(n), None) => (MsgKind::Note, n),
                (None, Some(c)) => (MsgKind::Cc, c),
                _ => return Err(err("exactly one of `note` or `cc` is required".into())),
            };
            for (slot, channel) in expand_channels(&file, &spec.channel, spec.deck).map_err(err)? {
                for rep in 0..spec.repeat.unwrap_or(1) {
                    let args = repeat_args(&spec.args, rep, &spec.index_arg, spec.index_base);
                    let template = parse_action(&spec.action, &args)?;
                    if template.needs_deck && slot.is_none() {
                        return Err(err("deck action needs a channel set or `deck`".into()));
                    }
                    let number = base
                        .checked_add(rep * spec.step)
                        .filter(|n| *n < 0x80)
                        .ok_or_else(|| err("MIDI number out of range".into()))?;
                    let addr = MidiAddr {
                        kind,
                        channel,
                        number,
                    };
                    let mode = spec.mode.unwrap_or(if spec.lsb.is_some() {
                        InputMode::Absolute14
                    } else {
                        match template.natural {
                            Natural::Button => InputMode::Button,
                            Natural::Absolute => InputMode::Absolute,
                            Natural::Relative => InputMode::Relative,
                        }
                    });
                    let lsb = match mode {
                        InputMode::Absolute14 => {
                            if kind != MsgKind::Cc {
                                return Err(err("absolute14 requires `cc`".into()));
                            }
                            let l = spec
                                .lsb
                                .map(|l| l + rep * spec.step)
                                .unwrap_or(number + 0x20);
                            Some(MidiAddr::cc(channel, l))
                        }
                        _ => None,
                    };
                    let takeover = spec.takeover.unwrap_or(
                        file.options.soft_takeover
                            && matches!(mode, InputMode::Absolute | InputMode::Absolute14),
                    );
                    let name = match (&spec.name, spec.repeat) {
                        (Some(n), Some(_)) => format!("{n} {}", rep as i64 + spec.index_base + 1),
                        (Some(n), None) => n.clone(),
                        (None, _) => spec.action.clone(),
                    };
                    let name = match slot {
                        Some(s) if spec.deck.is_none() => format!("{name} (deck {s})"),
                        _ => name,
                    };
                    inputs.push(InputBinding {
                        name,
                        addr,
                        lsb,
                        mode,
                        encoding: spec.encoding.unwrap_or_default(),
                        slot,
                        shift: spec.shift,
                        invert: spec.invert,
                        takeover,
                        verify: spec.verify,
                        confirmed: spec.confirmed,
                        not_in_answer: spec.not_in_answer,
                        template: Arc::new(template),
                    });
                }
            }
        }

        let mut outputs = Vec::new();
        for (n, spec) in file.outputs.iter().enumerate() {
            let entry = format!("output #{n} ({})", spec.target);
            let err = |msg: String| MappingError::Entry {
                entry: entry.clone(),
                msg,
            };
            let (kind, base) = match (spec.note, spec.cc) {
                (Some(n), None) => (MsgKind::Note, n),
                (None, Some(c)) => (MsgKind::Cc, c),
                _ => return Err(err("exactly one of `note` or `cc` is required".into())),
            };
            let palette = match &spec.palette {
                Some(p) => Some(
                    palettes
                        .get(p)
                        .cloned()
                        .ok_or_else(|| err(format!("unknown palette `{p}`")))?,
                ),
                None => None,
            };
            for (slot, channel) in expand_channels(&file, &spec.channel, spec.deck).map_err(err)? {
                for rep in 0..spec.repeat.unwrap_or(1) {
                    let args = repeat_args(&spec.args, rep, &spec.index_arg, spec.index_base);
                    let number = base
                        .checked_add(rep * spec.step)
                        .filter(|n| *n < 0x80)
                        .ok_or_else(|| err("MIDI number out of range".into()))?;
                    let addr = MidiAddr {
                        kind,
                        channel,
                        number,
                    };
                    // With software layers a slot shows any deck of its side.
                    let decks: Vec<DeckVariant> = match (slot, &software_layers) {
                        (Some(s), Some(l)) => {
                            let side = l
                                .sides
                                .get(s as usize - 1)
                                .ok_or_else(|| err(format!("slot {s} has no side in [layers]")))?;
                            side.iter().map(|d| (Some(*d), Some((s, *d)))).collect()
                        }
                        _ => vec![(slot, None)],
                    };
                    for (deck, active_when) in decks {
                        let target = parse_target(&spec.target, deck, &args)?;
                        let mode = spec.mode.unwrap_or(if spec.lsb.is_some() {
                            OutputMode::Value14
                        } else if matches!(
                            target,
                            FeedbackTarget::Deck { element, .. } if element.is_value()
                        ) {
                            OutputMode::Value
                        } else if palette.is_some() {
                            OutputMode::Color
                        } else if matches!(
                            target,
                            FeedbackTarget::MasterVuLeft
                                | FeedbackTarget::MasterVuRight
                                | FeedbackTarget::Mixer {
                                    element: MixerElement::Vu,
                                    ..
                                }
                                | FeedbackTarget::Deck {
                                    element: DeckElement::JogIndicator,
                                    ..
                                }
                        ) {
                            OutputMode::Level
                        } else {
                            OutputMode::Led
                        });
                        let lsb = match mode {
                            OutputMode::Value14 => {
                                if kind != MsgKind::Cc {
                                    return Err(err("value14 requires `cc`".into()));
                                }
                                let l = spec
                                    .lsb
                                    .map(|l| l as u16 + rep as u16 * spec.step as u16)
                                    .unwrap_or(number as u16 + 0x20);
                                if l >= 0x80 {
                                    return Err(err("LSB controller out of range".into()));
                                }
                                Some(MidiAddr::cc(channel, l as u8))
                            }
                            _ => None,
                        };
                        let min_interval_ms = spec.min_interval_ms.unwrap_or(match mode {
                            OutputMode::Level => file.options.meter_interval_ms,
                            _ => 0,
                        });
                        outputs.push(OutputBinding {
                            name: spec.target.clone(),
                            target,
                            addr,
                            lsb,
                            mode,
                            offset: spec.offset,
                            on: spec.on,
                            off: spec.off,
                            dim: spec.dim,
                            blink: spec.blink,
                            min: spec.min,
                            max: spec.max,
                            palette: palette.clone(),
                            min_interval_ms,
                            active_when,
                            verify: spec.verify,
                            confirmed: spec.confirmed,
                        });
                    }
                }
            }
        }

        let mut hid_inputs = Vec::new();
        for (n, spec) in file.hid_inputs.iter().enumerate() {
            let entry = spec
                .name
                .clone()
                .unwrap_or_else(|| format!("hid input #{n} ({})", spec.action));
            let err = |msg: String| MappingError::Entry {
                entry: entry.clone(),
                msg,
            };
            let field = HidField::new(spec.report, spec.byte, spec.size, spec.mask).map_err(err)?;
            let template = parse_action(&spec.action, &spec.args)?;
            if template.needs_deck && spec.deck.is_none() {
                return Err(err("deck action needs `deck`".into()));
            }
            let mode = spec.mode.unwrap_or(match template.natural {
                Natural::Button => InputMode::Button,
                Natural::Absolute => InputMode::Absolute,
                Natural::Relative => InputMode::Relative,
            });
            let decode = match mode {
                InputMode::Button => HidDecode::Button,
                InputMode::Absolute => {
                    let range = spec.range.unwrap_or(field.max());
                    if range == 0 || range > field.max() {
                        return Err(err(format!("range {range} does not fit the mask")));
                    }
                    HidDecode::Absolute { range }
                }
                InputMode::Relative => HidDecode::Relative,
                InputMode::Absolute14 => {
                    return Err(err("absolute14 is for MIDI; use `size = 2`".into()));
                }
            };
            let takeover = spec
                .takeover
                .unwrap_or(file.options.soft_takeover && mode == InputMode::Absolute);
            let name = spec.name.clone().unwrap_or_else(|| spec.action.clone());
            let name = match spec.deck {
                Some(d) if template.needs_deck => format!("{name} (deck {d})"),
                _ => name,
            };
            hid_inputs.push(HidBinding {
                name,
                field,
                decode,
                slot: spec.deck,
                shift: spec.shift,
                invert: spec.invert,
                takeover,
                verify: spec.verify,
                confirmed: spec.confirmed,
                template: Arc::new(template),
            });
        }
        let mut hid_index: HashMap<u8, Vec<usize>> = HashMap::new();
        for (i, b) in hid_inputs.iter().enumerate() {
            hid_index.entry(b.field.report).or_default().push(i);
        }

        let mut hid_output_reports: Vec<(u8, usize)> = Vec::new();
        for r in &file.hid_output_reports {
            if r.size < 2 || r.size > 4096 {
                return Err(MappingError::Entry {
                    entry: format!("hid output report 0x{:02X}", r.report),
                    msg: format!("size {} out of range 2..=4096", r.size),
                });
            }
            if hid_output_reports.iter().any(|(id, _)| *id == r.report) {
                return Err(MappingError::Entry {
                    entry: format!("hid output report 0x{:02X}", r.report),
                    msg: "declared twice".into(),
                });
            }
            hid_output_reports.push((r.report, r.size));
        }
        let mut hid_outputs = Vec::new();
        for (n, spec) in file.hid_outputs.iter().enumerate() {
            let entry = spec
                .name
                .clone()
                .unwrap_or_else(|| format!("hid output #{n} ({})", spec.target));
            let err = |msg: String| MappingError::Entry {
                entry: entry.clone(),
                msg,
            };
            let size = hid_output_reports
                .iter()
                .find(|(id, _)| *id == spec.report)
                .map(|(_, s)| *s)
                .ok_or_else(|| {
                    err(format!(
                        "report 0x{:02X} has no [[hid_output_report]]",
                        spec.report
                    ))
                })?;
            if spec.offset == 0 || spec.offset >= size {
                return Err(err(format!(
                    "offset 0x{:02X} outside the report (1..{size})",
                    spec.offset
                )));
            }
            let target = parse_target(&spec.target, spec.deck, &spec.args)?;
            let name = spec.name.clone().unwrap_or_else(|| spec.target.clone());
            let name = match spec.deck {
                Some(d) => format!("{name} (deck {d})"),
                None => name,
            };
            hid_outputs.push(HidOutputBinding {
                name,
                target,
                report: spec.report,
                offset: spec.offset,
                on: spec.on,
                off: spec.off,
                dim: spec.dim,
                blink: spec.blink,
                invert: spec.invert,
                verify: spec.verify,
                confirmed: spec.confirmed,
            });
        }
        let mut hid_output_index: HashMap<FeedbackTarget, Vec<usize>> = HashMap::new();
        for (i, b) in hid_outputs.iter().enumerate() {
            hid_output_index.entry(b.target.clone()).or_default().push(i);
        }

        let mut input_index: HashMap<MidiAddr, Vec<usize>> = HashMap::new();
        for (i, b) in inputs.iter().enumerate() {
            input_index.entry(b.addr).or_default().push(i);
            if let Some(l) = b.lsb {
                input_index.entry(l).or_default().push(i);
            }
        }
        let mut output_index: HashMap<FeedbackTarget, Vec<usize>> = HashMap::new();
        for (i, b) in outputs.iter().enumerate() {
            output_index.entry(b.target.clone()).or_default().push(i);
        }
        Ok(Mapping {
            file,
            inputs,
            outputs,
            hid_inputs,
            hid_outputs,
            hid_output_reports,
            input_index,
            output_index,
            hid_index,
            hid_output_index,
        })
    }
}

/// (deck, `active_when` side/deck) an output binding is expanded for.
type DeckVariant = (Option<u8>, Option<(u8, u8)>);

/// Expands a channel reference to (deck slot, wire channel) pairs.
fn expand_channels(
    file: &MappingFile,
    ch: &ChannelRef,
    deck: Option<u8>,
) -> Result<Vec<(Option<u8>, u8)>, String> {
    match ch {
        ChannelRef::Fixed(c) if *c < 16 => Ok(vec![(deck, *c)]),
        ChannelRef::Fixed(c) => Err(format!("channel {c} out of range 0..15")),
        ChannelRef::Set(name) => {
            let set = file
                .channels
                .get(name)
                .ok_or_else(|| format!("unknown channel set `{name}`"))?;
            if deck.is_some() {
                return Err("`deck` cannot be combined with a channel set".into());
            }
            set.iter()
                .enumerate()
                .map(|(i, c)| {
                    if *c < 16 {
                        Ok((Some(i as u8 + 1), *c))
                    } else {
                        Err(format!("channel {c} out of range"))
                    }
                })
                .collect()
        }
    }
}

/// Resolves array arguments and the index argument for repetition `rep`.
fn repeat_args(args: &Table, rep: u8, index_arg: &Option<String>, base: i64) -> Table {
    let mut t: Table = args
        .iter()
        .map(|(k, v)| {
            let v = match v {
                Value::Array(a) => a.get(rep as usize).cloned().unwrap_or(Value::Integer(0)),
                v => v.clone(),
            };
            (k.clone(), v)
        })
        .collect();
    if let Some(k) = index_arg {
        t.insert(k.clone(), Value::Integer(rep as i64 + base));
    }
    t
}

fn targ_err(name: &str, msg: &str) -> MappingError {
    MappingError::Action {
        action: name.to_string(),
        msg: msg.to_string(),
    }
}

/// Parses an output target name.
pub fn parse_target(
    name: &str,
    deck: Option<u8>,
    args: &Table,
) -> Result<FeedbackTarget, MappingError> {
    let s = |k: &str| match args.get(k) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(targ_err(name, &format!("missing string argument `{k}`"))),
    };
    let u = |k: &str| match args.get(k) {
        Some(Value::Integer(i)) if (0..=255).contains(i) => Ok(*i as u8),
        _ => Err(targ_err(name, &format!("missing integer argument `{k}`"))),
    };
    let pad_mode = || {
        let m = s("mode")?;
        PadMode::parse(&m).ok_or_else(|| targ_err(name, &format!("unknown pad mode `{m}`")))
    };
    if let Some(el) = name.strip_prefix("deck.") {
        let deck =
            deck.ok_or_else(|| targ_err(name, "deck target needs a channel set or `deck`"))?;
        let element = match el {
            "play" => DeckElement::Play,
            "cue" => DeckElement::Cue,
            "sync" => DeckElement::Sync,
            "master" => DeckElement::Master,
            "keylock" => DeckElement::KeyLock,
            "key_sync" => DeckElement::KeySync,
            "slip" => DeckElement::Slip,
            "quantize" => DeckElement::Quantize,
            "reverse" => DeckElement::Reverse,
            "censor" => DeckElement::Censor,
            "vinyl" => DeckElement::Vinyl,
            "tempo_reset" => DeckElement::TempoReset,
            "tempo_range" => DeckElement::TempoRange,
            "loop_in" => DeckElement::LoopIn,
            "loop_out" => DeckElement::LoopOut,
            "reloop" => DeckElement::Reloop,
            "loop_active" => DeckElement::LoopActive,
            "loaded" => DeckElement::Loaded,
            "shift" => DeckElement::Shift,
            "jog_indicator" => DeckElement::JogIndicator,
            "selected" => DeckElement::Selected,
            "time_remaining" => DeckElement::TimeRemaining,
            "bpm" => DeckElement::Bpm,
            "speed" => DeckElement::Speed,
            "time_minutes" => DeckElement::TimeMinutes,
            "time_seconds" => DeckElement::TimeSeconds,
            "position_angle" => DeckElement::PositionAngle,
            "cue_angle" => DeckElement::CueAngle,
            "key" => DeckElement::Key,
            "key_shift" => DeckElement::KeyShift,
            "stem_active" => DeckElement::StemActive({
                let st = s("stem")?;
                StemPart::parse(&st)
                    .ok_or_else(|| targ_err(name, &format!("unknown stem `{st}`")))?
            }),
            "pad_mode" => DeckElement::PadMode(pad_mode()?),
            "pad" => DeckElement::Pad {
                mode: pad_mode()?,
                index: u("index")?,
            },
            _ => return Err(MappingError::UnknownTarget(name.into())),
        };
        return Ok(FeedbackTarget::Deck { deck, element });
    }
    if let Some(el) = name.strip_prefix("mixer.") {
        let channel =
            deck.ok_or_else(|| targ_err(name, "mixer target needs a channel set or `deck`"))?;
        let element = match el {
            "cue" => MixerElement::Cue,
            "channel_fx" => MixerElement::ChannelFx,
            "vu" => MixerElement::Vu,
            "crossfader_assign" => MixerElement::CrossfaderAssign(match s("side")?.as_str() {
                "a" => CrossfaderSide::A,
                "thru" => CrossfaderSide::Thru,
                "b" => CrossfaderSide::B,
                _ => return Err(targ_err(name, "side must be a, thru or b")),
            }),
            _ => return Err(MappingError::UnknownTarget(name.into())),
        };
        return Ok(FeedbackTarget::Mixer { channel, element });
    }
    Ok(match name {
        "master.vu_left" => FeedbackTarget::MasterVuLeft,
        "master.vu_right" => FeedbackTarget::MasterVuRight,
        "master_cue" => FeedbackTarget::MasterCue,
        "tempo_fx.on" => FeedbackTarget::TempoFxOn {
            unit: u("unit").unwrap_or(1),
        },
        "tempo_fx.release" => FeedbackTarget::TempoFxRelease {
            unit: u("unit").unwrap_or(1),
        },
        "tempo_fx.assigned" => FeedbackTarget::TempoFxAssigned {
            unit: u("unit").unwrap_or(1),
            channel: match u("channel")? {
                0 => return Err(targ_err(name, "channel is 1-based")),
                c => c,
            },
        },
        "channel_fx" => FeedbackTarget::ChannelFx(s("effect")?),
        "channel_fx.part" => FeedbackTarget::ChannelFxPart({
            let st = s("stem")?;
            StemPart::parse(&st).ok_or_else(|| targ_err(name, &format!("unknown stem `{st}`")))?
        }),
        "channel_fx.filter" => FeedbackTarget::ChannelFxFilter,
        "channel_fx.slot" => FeedbackTarget::ChannelFxSlot(match u("slot")? {
            slot @ 1..=4 => slot,
            slot => return Err(targ_err(name, &format!("slot must be 1 to 4, not {slot}"))),
        }),
        "sampler.cue" => FeedbackTarget::SamplerCue,
        "recording" => FeedbackTarget::Recording,
        "mic" => FeedbackTarget::Mic,
        "key_camelot" => FeedbackTarget::KeyCamelot,
        "view.browser" => FeedbackTarget::BrowserExpanded,
        "player.preview" => FeedbackTarget::PreviewPlaying,
        "pattern_player.playing" => FeedbackTarget::PatternPlaying {
            unit: u("unit").unwrap_or(1),
        },
        "pattern_player.page" => FeedbackTarget::PatternPage {
            deck: deck.ok_or_else(|| targ_err(name, "pattern_player.page needs a deck"))?,
        },
        "pattern_player.assigned" => FeedbackTarget::PatternAssigned {
            unit: u("unit").unwrap_or(1),
            channel: match u("channel")? {
                0 => return Err(targ_err(name, "channel is 1-based")),
                c => c,
            },
        },
        _ => return Err(MappingError::UnknownTarget(name.into())),
    })
}
