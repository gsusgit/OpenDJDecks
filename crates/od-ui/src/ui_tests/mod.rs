//! Headless UI tests (SPEC §16.2 "UI" layer, §16.3 view completeness,
//! §16.4 flows).
//!
//! The real [`App`](crate::App) window runs on Slint's testing backend: no
//! display, no event loop, mock time. Each test thread gets its own backend
//! (`init_no_event_loop`), a temporary library with generated audio files
//! ([`Fixture`]) and an app whose engine renders into nothing
//! (`AppConfig::null_audio`), so decks load, play and record without an
//! audio device. Elements are found by their `accessible-id`
//! (docs/parity.md); input is synthesised at the element's centre (clicks,
//! double-clicks, right-clicks, drags, wheel, keys) and the resulting
//! library / engine state is asserted.
//!
//! - [`harness`]: fixture, app start-up, time, element lookup, input
//! - [`views`]: SPEC §16.3 view completeness against `tests/parity/views.toml`
//! - [`flows`]: SPEC §16.4 flows from `tests/parity/flows.toml`, counting steps
//! - [`features`]: behaviour tests for features of `tests/parity/features.toml`
//! - [`prepare`]: Prepare / browser behaviour tests (file drops, controller
//!   browsing, source rail, layouts, panel toggles, batch separation)
//! - [`editing`]: phrase display and editing, edit mode, sub-browser

mod access;
mod help_overlay;
mod touch;
mod alignment;
mod craft;
mod create;
mod browser;
mod browser_craft;
mod design;
mod dj_craft;
mod perform_craft;
mod editing;
mod edit_in_prepare;
mod features;
mod flows;
mod mix;
mod mix_tools;
mod blend;
pub(crate) mod harness;
mod perform;
mod prepare;
mod remote;
mod routing;
mod waveform;
mod session;
mod stage;
mod stems_model;
mod views;
mod hierarchy;
mod layouts;
mod lighting_person;
mod lighting_craft;
mod lighting_operator;
mod overflow;
mod set_safety;
mod soulseek;
