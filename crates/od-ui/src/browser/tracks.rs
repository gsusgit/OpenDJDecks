//! The track list: loading and sorting rows, the table view model, the
//! PREVIEW column waveforms and the set flow.

use crate::app::App;
use crate::models::model;
use crate::settings::SortSpec;
use crate::state::AppState;
use crate::{TrackRow, format, render, smart_text};
use crossbeam_channel::{Receiver, Sender, unbounded};
use od_core::TrackId;
use od_library::{NodeKind, SortKey, TrackRecord};
use slint::{ComponentHandle, SharedString};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

/// Column name (as used by the table header) → library sort key (the
/// columns the library can sort in SQL).
pub(crate) fn sort_key(s: &str) -> Option<SortKey> {
    Some(match s {
        "date_added" => SortKey::DateAdded,
        "title" => SortKey::Title,
        "artist" => SortKey::Artist,
        "album" => SortKey::Album,
        "genre" => SortKey::Genre,
        "bpm" => SortKey::Bpm,
        "key" => SortKey::Key,
        "rating" => SortKey::Rating,
        "duration" => SortKey::Duration,
        "play_count" => SortKey::PlayCount,
        _ => return None,
    })
}

/// Sort columns compared in memory only ("match" needs the reference track,
/// see [`sort_rows_with`]).
const MEMORY_ONLY: [&str; 6] = ["label", "comment", "colour", "year", "bitrate", "match"];

/// Whether `column` is a sortable column.
pub(crate) fn sort_key_known(column: &str) -> bool {
    sort_key(column).is_some() || MEMORY_ONLY.contains(&column)
}

/// Initial direction when a column is first chosen for sorting.
pub(crate) fn default_descending(column: &str) -> bool {
    matches!(
        column,
        "date_added" | "rating" | "bpm" | "play_count" | "bitrate" | "year" | "match"
    )
}

/// What the list sort needs from a row (library tracks and Explorer files).
pub(crate) trait SortFields {
    fn title(&self) -> &str;
    fn artist(&self) -> &str;
    fn genre(&self) -> &str;
    fn bpm(&self) -> Option<f64>;
    fn key(&self) -> Option<od_core::MusicalKey>;
    fn rating(&self) -> u8;
    fn duration(&self) -> f64;
    fn date_added(&self) -> &str;
    fn album(&self) -> &str {
        ""
    }
    fn label(&self) -> &str {
        ""
    }
    fn comment(&self) -> &str {
        ""
    }
    /// Index of the colour tag (1..=8), 0 = none.
    fn colour(&self) -> u8 {
        0
    }
    fn year(&self) -> u16 {
        0
    }
    fn play_count(&self) -> u32 {
        0
    }
    fn bitrate(&self) -> u32 {
        0
    }
}

impl SortFields for TrackRecord {
    fn title(&self) -> &str {
        &self.tags.title
    }
    fn artist(&self) -> &str {
        &self.tags.artist
    }
    fn genre(&self) -> &str {
        &self.tags.genre
    }
    fn bpm(&self) -> Option<f64> {
        self.bpm
    }
    fn key(&self) -> Option<od_core::MusicalKey> {
        self.key
    }
    fn rating(&self) -> u8 {
        self.tags.rating
    }
    fn duration(&self) -> f64 {
        self.duration
    }
    fn date_added(&self) -> &str {
        &self.date_added
    }
    fn album(&self) -> &str {
        &self.tags.album
    }
    fn label(&self) -> &str {
        &self.tags.label
    }
    fn comment(&self) -> &str {
        &self.tags.comment
    }
    fn colour(&self) -> u8 {
        colour_index(self.tags.color)
    }
    fn year(&self) -> u16 {
        self.tags.year.unwrap_or(0)
    }
    fn play_count(&self) -> u32 {
        self.play_count
    }
    fn bitrate(&self) -> u32 {
        self.bit_rate.unwrap_or(0)
    }
}

/// 1..=8 for the eight track colours, 0 for none.
pub(crate) fn colour_index(c: Option<od_core::CueColor>) -> u8 {
    c.and_then(|c| {
        od_core::TRACK_COLORS
            .iter()
            .position(|(_, t)| *t == c)
    })
    .map(|i| i as u8 + 1)
    .unwrap_or(0)
}

/// How the KEY column sorts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum KeyOrder {
    /// Around the circle of fifths: 1A, 1B, 2A, 2B, … (Camelot order).
    #[default]
    Circle,
    /// By the key text shown in the given notation.
    Alphabetical(od_core::KeyNotation),
}

/// Key order of two rows (rows without a key first when ascending).
fn compare_keys(
    a: Option<od_core::MusicalKey>,
    b: Option<od_core::MusicalKey>,
    order: KeyOrder,
) -> Ordering {
    match order {
        KeyOrder::Circle => {
            // Camelot letters: minor (A) before major (B) at each number.
            let wheel = |k: Option<od_core::MusicalKey>| {
                k.map(|k| (k.camelot_number(), k.mode == od_core::Mode::Major))
            };
            wheel(a).cmp(&wheel(b))
        }
        KeyOrder::Alphabetical(notation) => {
            let text = |k: Option<od_core::MusicalKey>| k.map(|k| k.format(notation).to_lowercase());
            text(a).cmp(&text(b))
        }
    }
}

/// Compares two rows by sort column `column` (ascending).
pub(crate) fn compare<T: SortFields>(
    a: &T,
    b: &T,
    column: &str,
    key_order: KeyOrder,
) -> Ordering {
    let text = |x: &str, y: &str| x.to_lowercase().cmp(&y.to_lowercase());
    match column {
        "title" => text(a.title(), b.title()),
        "artist" => text(a.artist(), b.artist()),
        "album" => text(a.album(), b.album()),
        "genre" => text(a.genre(), b.genre()),
        "label" => text(a.label(), b.label()),
        "comment" => text(a.comment(), b.comment()),
        "bpm" => a.bpm().unwrap_or(0.0).total_cmp(&b.bpm().unwrap_or(0.0)),
        "key" => compare_keys(a.key(), b.key(), key_order),
        "rating" => a.rating().cmp(&b.rating()),
        "duration" => a.duration().total_cmp(&b.duration()),
        "colour" => a.colour().cmp(&b.colour()),
        "year" => a.year().cmp(&b.year()),
        "play_count" => a.play_count().cmp(&b.play_count()),
        "bitrate" => a.bitrate().cmp(&b.bitrate()),
        "date_added" => a.date_added().cmp(b.date_added()),
        _ => Ordering::Equal,
    }
}

/// Sorts `rows` in place by column name, then by the secondary columns
/// `then`; unknown columns ("position") keep the order.
pub(crate) fn sort_rows<T: SortFields>(
    rows: &mut [T],
    column: &str,
    descending: bool,
    then: &[SortSpec],
    key_order: KeyOrder,
) {
    sort_rows_with(rows, column, descending, then, key_order, &|_| 0.0);
}

/// [`sort_rows`] with the MATCH column ranked by `matching` (higher is a
/// better fit with the reference track).
pub(crate) fn sort_rows_with<T: SortFields>(
    rows: &mut [T],
    column: &str,
    descending: bool,
    then: &[SortSpec],
    key_order: KeyOrder,
    matching: &dyn Fn(&T) -> f64,
) {
    if !sort_key_known(column) {
        return;
    }
    let keys: Vec<(&str, bool)> = std::iter::once((column, descending))
        .chain(then.iter().map(|s| (s.column.as_str(), s.descending)))
        .filter(|(c, _)| sort_key_known(c))
        .collect();
    if keys.is_empty() {
        return;
    }
    rows.sort_by(|a, b| {
        for (c, desc) in &keys {
            let o = if *c == "match" {
                matching(a).total_cmp(&matching(b))
            } else {
                compare(a, b, c, key_order)
            };
            let o = if *desc { o.reverse() } else { o };
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
}

impl AppState {
    /// [Block 2] Whether an edit of single tracks keeps the list's members
    /// and order, so their rows can be patched in place: the library or a
    /// plain playlist, by date added or by position, unsearched and
    /// unfiltered. Anything else reloads in full.
    pub fn patchable(&self) -> bool {
        let b = &self.browser;
        self.explorer.open.is_none()
            && !self.read_only()
            && b.special.is_none()
            && b.search.trim().is_empty()
            && !b.filter.active()
            && !b.filter.unplayed
            && matches!(b.sort.as_str(), "date_added" | "position")
            && self.settings.browser.sort_then.is_empty()
            && !matches!(self.node_kind(), Some(NodeKind::Smart | NodeKind::Set))
    }

    pub fn node_kind(&self) -> Option<NodeKind> {
        self.browser
            .node
            .and_then(|n| self.src().node(n).ok())
            .map(|n| n.kind)
    }

    /// Library tracks of the selected rows.
    pub fn selected_ids(&self) -> Vec<TrackId> {
        if self.explorer.open.is_some() {
            return self.explorer.selected_ids(&self.browser.selection);
        }
        self.browser
            .selection
            .iter()
            .filter_map(|&i| self.browser.rows.get(i))
            .map(|t| t.id)
            .collect()
    }

    /// Library tracks of every row of the list on screen.
    pub fn list_ids(&self) -> Vec<TrackId> {
        if self.explorer.open.is_some() {
            return self.explorer.selected_ids(&(0..self.explorer.files.len()).collect());
        }
        self.browser.rows.iter().map(|t| t.id).collect()
    }

    /// Number of rows in the list on screen.
    pub fn row_count(&self) -> usize {
        if self.explorer.open.is_some() {
            self.explorer.files.len()
        } else {
            self.browser.rows.len()
        }
    }

    /// What the rows before the search depend on.
    fn search_key(&self) -> super::SearchKey {
        let b = &self.browser;
        super::SearchKey {
            special: b.special.clone(),
            node: b.node,
            sort: b.sort.clone(),
            descending: b.descending,
            stick: b.stick.as_ref().map(|(i, _)| *i),
        }
    }

    /// The rows of the current list before search and filter.
    fn source_rows(&self) -> Vec<TrackRecord> {
        let b = &self.browser;
        match (&b.special, b.node) {
            (Some(sp), _) => super::sources::rows(
                &self.lib,
                sp,
                &b.tag_list,
                b.similar_track,
                &b.auto.lists,
            ),
            (None, None) => self
                .src()
                .tracks(sort_key(&b.sort).unwrap_or_default(), b.descending)
                .unwrap_or_default(),
            (None, Some(n)) => self.src().node_tracks(n).unwrap_or_default(),
        }
    }

    /// [63] A new search over the same list: the rows before the search and
    /// their folded text are kept from the last keystroke, so a keystroke
    /// only scores, filters and projects. Any other change reloads in full
    /// ([`AppState::load_rows`]).
    pub fn load_rows_search(&mut self) {
        if self.explorer.open.is_some() {
            self.load_rows();
            return;
        }
        let key = self.search_key();
        if self.browser.search_base.as_ref().is_none_or(|b| b.key != key) {
            let rows = self.source_rows();
            let folded = rows.iter().map(super::fuzzy::Folded::of).collect();
            self.browser.search_base = Some(super::SearchBase { key, rows, folded });
        }
        let b = &self.browser;
        let base = b.search_base.as_ref().expect("built above");
        let searching = !b.search.trim().is_empty();
        let ranked = searching && b.search_ranked;
        let q = super::fuzzy::Query::new(&b.search);
        let mut hits = super::fuzzy::matches(&q, &base.folded);
        if ranked {
            hits.sort_by(|a, b| b.1.cmp(&a.1));
        }
        let mut rows: Vec<TrackRecord> = hits
            .iter()
            .map(|(i, _)| &base.rows[*i])
            .filter(|t| {
                !b.filter.active()
                    || b.filter.matches(
                        t,
                        b.user_tags.get(&t.id).map(Vec::as_slice).unwrap_or(&[]),
                        b.reference.as_ref(),
                    )
            })
            .filter(|t| !(b.filter.unplayed && !self.read_only() && b.played_tonight.contains(&t.id)))
            .cloned()
            .collect();
        let then = &self.settings.browser.sort_then;
        let sql_sorted = b.node.is_none()
            && b.special.is_none()
            && !searching
            && sort_key(&b.sort).is_some()
            && b.sort != "key";
        if !ranked && (!sql_sorted || !then.is_empty()) {
            let reference = b.match_ref.as_ref();
            let key_order = self.settings.key_order();
            sort_rows_with(&mut rows, &b.sort, b.descending, then, key_order, &|t: &TrackRecord| {
                super::filter::match_with(reference, t.bpm, t.key).rank()
            });
        }
        self.set_rows(rows);
    }

    /// The new rows, keeping the selection on the same tracks.
    fn set_rows(&mut self, rows: Vec<TrackRecord>) {
        let selected: HashSet<TrackId> = self.selected_ids().into_iter().collect();
        let b = &mut self.browser;
        b.rows = rows;
        b.selection = b
            .rows
            .iter()
            .enumerate()
            .filter(|(_, t)| selected.contains(&t.id))
            .map(|(i, _)| i)
            .collect();
    }

    /// Reloads the rows of the current list, keeping the selection on the
    /// same tracks.
    pub fn load_rows(&mut self) {
        self.browser.search_base = None;
        if self.explorer.open.is_some() {
            let (col, desc) = (self.browser.sort.clone(), self.browser.descending);
            let key_order = self.settings.key_order();
            // The search box filters the open folder too.
            let search = self.browser.search.clone();
            self.explorer.filter(&search, &mut self.browser.selection);
            self.explorer.sort(&col, desc, &mut self.browser.selection, key_order);
            return;
        }
        self.browser.user_tags = self.src().all_user_tags().unwrap_or_default();
        let b = &self.browser;
        let searching = !b.search.trim().is_empty();
        let mut rows = match (&b.special, b.node) {
            (Some(sp), _) => super::sources::rows(
                &self.lib,
                sp,
                &b.tag_list,
                b.similar_track,
                &b.auto.lists,
            ),
            (None, None) => self
                .src()
                .tracks(sort_key(&b.sort).unwrap_or_default(), b.descending)
                .unwrap_or_default(),
            (None, Some(n)) => self.src().node_tracks(n).unwrap_or_default(),
        };
        let ranked = searching && b.search_ranked;
        if searching {
            super::fuzzy::filter_rank(&mut rows, &super::fuzzy::Query::new(&b.search), ranked);
        }
        if b.filter.active() {
            rows.retain(|t| {
                b.filter.matches(
                    t,
                    b.user_tags.get(&t.id).map(Vec::as_slice).unwrap_or(&[]),
                    b.reference.as_ref(),
                )
            });
        }
        if b.filter.unplayed && !self.read_only() {
            rows.retain(|t| !b.played_tonight.contains(&t.id));
        }
        let then = &self.settings.browser.sort_then;
        // The key order is always applied here: SQL only knows the stored text.
        let sql_sorted = b.node.is_none()
            && b.special.is_none()
            && !searching
            && sort_key(&b.sort).is_some()
            && b.sort != "key";
        if !ranked && (!sql_sorted || !then.is_empty()) {
            let reference = b.match_ref.as_ref();
            let key_order = self.settings.key_order();
            sort_rows_with(&mut rows, &b.sort, b.descending, then, key_order, &|t: &TrackRecord| {
                super::filter::match_with(reference, t.bpm, t.key).rank()
            });
        }
        let selected: HashSet<TrackId> = self.selected_ids().into_iter().collect();
        let b = &mut self.browser;
        b.rows = rows;
        b.selection = b
            .rows
            .iter()
            .enumerate()
            .filter(|(_, t)| selected.contains(&t.id))
            .map(|(i, _)| i)
            .collect();
    }
}

/// Table rows compare equal when every field but the preview image matches
/// and the preview is the same size (previews are cached per track and
/// never change once rendered). Avoids comparing pixel buffers.
pub(crate) fn same_row(a: &TrackRow, b: &TrackRow) -> bool {
    a.id == b.id
        && a.position == b.position
        && a.title == b.title
        && a.artist == b.artist
        && a.album == b.album
        && a.genre == b.genre
        && a.bpm == b.bpm
        && a.key == b.key
        && a.key_distance == b.key_distance
        && a.time == b.time
        && a.rating == b.rating
        && a.analysed == b.analysed
        && a.missing == b.missing
        && a.selected == b.selected
        && a.note == b.note
        && a.deck == b.deck
        && a.played == b.played
        && a.played_at == b.played_at
        && a.dnp == b.dnp
        && a.tag_color == b.tag_color
        && a.label == b.label
        && a.comment == b.comment
        && a.year == b.year
        && a.date_added == b.date_added
        && a.plays == b.plays
        && a.bitrate == b.bitrate
        && a.user_tag == b.user_tag
        && a.match_score == b.match_score
        && a.match_tip == b.match_tip
        && a.stems == b.stems
        && a.stems_text == b.stems_text
        && a.preview.size() == b.preview.size()
        && a.artwork.size() == b.artwork.size()
}

/// What the view decides for one table row, whatever its source (the
/// library list or a folder in the explorer).
pub(crate) struct TrackRowView {
    pub preview: slint::Image,
    pub artwork: slint::Image,
    pub id: i32,
    pub position: i32,
    /// The KEY column text, in the chosen notation.
    pub key: SharedString,
    pub key_distance: i32,
    pub selected: bool,
    /// Deck (1-based) the track is loaded on, 0 if none.
    pub deck: i32,
}

impl TrackRowView {
    /// A row of the library list.
    pub(crate) fn library(self, t: &TrackRecord, user_tags: &[od_library::UserTag]) -> TrackRow {
        self.build(
            t.tags.title.clone(),
            t.tags.artist.clone(),
            t.tags.album.clone(),
            t.tags.genre.clone(),
            t.bpm.map(|b| format!("{b:.1}")).unwrap_or_default(),
            format::time(t.duration),
            t.tags.rating as i32,
            t.analysis_version >= od_analysis::ANALYSIS_VERSION,
            t.missing,
            t.tags.color,
            t.tags.label.clone(),
            t.tags.comment.clone(),
            t.tags.year.map(|y| y.to_string()).unwrap_or_default(),
            t.date_added.get(..10).unwrap_or(&t.date_added).to_string(),
            count_text(t.play_count),
            t.bit_rate
                .filter(|b| *b > 0)
                .map(bitrate_text)
                .unwrap_or_default(),
            user_tags.iter().any(od_library::UserTag::is_do_not_play),
            user_tags
                .iter()
                .map(|m| m.value.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        )
    }

    /// A row of a folder in the explorer (Carpetas): library data once the
    /// file is in the collection, otherwise what the file itself gives.
    pub(crate) fn explorer(self, f: &crate::explorer::ExplorerFile) -> TrackRow {
        self.build(
            f.title.clone(),
            f.artist.clone(),
            f.album.clone(),
            f.genre.clone(),
            f.bpm.map(|b| format!("{b:.1}")).unwrap_or_default(),
            if f.duration > 0.0 {
                format::time(f.duration)
            } else {
                String::new()
            },
            f.rating as i32,
            f.analysed,
            f.missing,
            f.color,
            f.label.clone(),
            f.comment.clone(),
            if f.year > 0 {
                f.year.to_string()
            } else {
                String::new()
            },
            f.date_added.get(..10).unwrap_or(&f.date_added).to_string(),
            count_text(f.plays),
            if f.bitrate > 0 {
                bitrate_text(f.bitrate)
            } else {
                String::new()
            },
            // Folders carry no user tags: never "do not play", empty tag.
            false,
            String::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        self,
        title: String,
        artist: String,
        album: String,
        genre: String,
        bpm: String,
        time: String,
        rating: i32,
        analysed: bool,
        missing: bool,
        color: Option<od_core::CueColor>,
        label: String,
        comment: String,
        year: String,
        date_added: String,
        plays: String,
        bitrate: String,
        dnp: bool,
        user_tag: String,
    ) -> TrackRow {
        TrackRow {
            preview: self.preview,
            artwork: self.artwork,
            id: self.id,
            position: self.position,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            genre: genre.into(),
            bpm: bpm.into(),
            key: self.key,
            key_distance: self.key_distance,
            // List-only columns (MATCH, STEMS, played tonight); the caller
            // fills them for the list, folders keep the defaults.
            match_score: -1,
            time: time.into(),
            rating,
            analysed,
            missing,
            selected: self.selected,
            note: SharedString::new(),
            deck: self.deck,
            dnp,
            tag_color: color
                .map(|c| slint::Color::from_rgb_u8(c.r, c.g, c.b))
                .unwrap_or(slint::Color::from_argb_u8(0, 0, 0, 0)),
            label: label.into(),
            comment: comment.into(),
            year: year.into(),
            date_added: date_added.into(),
            plays: plays.into(),
            bitrate: bitrate.into(),
            user_tag: user_tag.into(),
            ..Default::default()
        }
    }
}

/// The PLAYS column: the count, empty when never played.
fn count_text(plays: u32) -> String {
    if plays > 0 {
        plays.to_string()
    } else {
        String::new()
    }
}

/// The BITRATE column, rounded to kbit/s ("320k").
fn bitrate_text(bitrate: u32) -> String {
    format!("{}k", (bitrate + 500) / 1000)
}

/// Camelot distance between two keys, -1 if either is unknown.
pub(crate) fn key_distance(a: Option<od_core::MusicalKey>, b: Option<od_core::MusicalKey>) -> i32 {
    match (a, b) {
        (Some(a), Some(b)) => a.camelot_distance(b) as i32,
        _ => -1,
    }
}

/// Cover thumbnails decoded off the UI thread: requests go to a worker,
/// finished thumbnails come back through the frame tick.
pub(crate) struct ArtLoader {
    tx: Sender<Vec<((bool, TrackId), Option<SharedPixelBuffer<Rgba8Pixel>>)>>,
    rx: Receiver<Vec<((bool, TrackId), Option<SharedPixelBuffer<Rgba8Pixel>>)>>,
    pending: RefCell<HashSet<(bool, TrackId)>>,
    /// A worker is running: one at a time, or a fast scroll stacks a thread
    /// per refresh and they all decode the same kind of covers at once.
    running: Arc<AtomicBool>,
}

impl Default for ArtLoader {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            tx,
            rx,
            pending: RefCell::default(),
            running: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Edge of the ARTWORK column thumbnail (logical px).
const ART_PX: f32 = 22.0;

/// Clears the loader's busy flag when the worker ends, even on an early
/// return (a closed channel) or a panic.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::Release);
    }
}

/// Renders missing PREVIEW-column waveforms of `ids` and queues their cover
/// thumbnails (bounded so very large lists stay fast; the caches keep both
/// for later refreshes).
pub(crate) fn list_images(app: &App, ids: &[TrackId]) {
    // Only the rows on screen (plus a margin for the next flick): the whole
    // list was 3000 covers and 3000 waveform previews, which `perf` measured
    // as the app's main CPU cost.
    let (first, count) = {
        let st = app.state.borrow();
        st.browser.viewport
    };
    let from = first.saturating_sub(8).min(ids.len());
    let to = (first + count + 24).min(ids.len());
    let ids = &ids[from..to];
    let scale = app.ui.window().scale_factor();
    let (w, h) = ((110.0 * scale) as u32, (20.0 * scale) as u32);
    let mut st = app.state.borrow_mut();
    let ro = st.read_only();
    for id in ids
        .iter()
        .filter(|id| !st.browser.previews.contains_key(&(ro, **id)))
        .copied()
        .collect::<Vec<_>>()
    {
        let a = st.src().analysis(id).unwrap_or_default();
        if !a.waveform.columns.is_empty() {
            let img = render::preview(&a.waveform, w, h);
            st.browser.previews.insert((ro, id), img);
        }
    }
    let art = &app.browser.art;
    let wanted: Vec<TrackId> = {
        let pending = art.pending.borrow();
        ids.iter()
            .filter(|id| {
                !st.browser.artworks.contains_key(&(ro, **id)) && !pending.contains(&(ro, **id))
            })
            .copied()
            .collect()
    };
    let Some(path) = st.src().path().map(|p| p.to_path_buf()) else {
        return;
    };
    if wanted.is_empty() {
        return;
    }
    if art.running.load(AtomicOrdering::Acquire) {
        // The worker in flight picks these up on the next refresh; two at once
        // only doubles the decoding for the same screen.
        return;
    }
    art.pending
        .borrow_mut()
        .extend(wanted.iter().map(|id| (ro, *id)));
    let tx = art.tx.clone();
    let busy = art.running.clone();
    busy.store(true, AtomicOrdering::Release);
    let size = (ART_PX * scale).round() as u32;
    std::thread::Builder::new()
        .name("od-artwork".into())
        .spawn(move || {
            let _done = Busy(busy);
            let mut batch = Vec::new();
            let mut found = HashSet::new();
            let _ = od_library::Library::read_artworks(&path, &wanted, |id, data| {
                found.insert(id);
                batch.push(((ro, id), render::artwork_pixels(&data, size)));
                if batch.len() >= 32 {
                    return tx.send(std::mem::take(&mut batch)).is_ok();
                }
                true
            });
            batch.extend(
                wanted
                    .iter()
                    .filter(|id| !found.contains(id))
                    .map(|id| ((ro, *id), None)),
            );
            let _ = tx.send(batch);
        })
        .ok();
}

/// Where cover thumbnails made elsewhere (the cover search) are sent.
pub(crate) fn art_sender(app: &App) -> Sender<Vec<((bool, TrackId), Option<SharedPixelBuffer<Rgba8Pixel>>)>> {
    app.browser.art.tx.clone()
}

/// Edge of an ARTWORK column thumbnail in physical pixels.
pub(crate) fn art_px(app: &App) -> u32 {
    (ART_PX * app.ui.window().scale_factor()).round() as u32
}

/// Frame tick: finished cover thumbnails go into the cache and the list.
pub(crate) fn poll_artworks(app: &App) {
    let art = &app.browser.art;
    let done: Vec<_> = art.rx.try_iter().flatten().collect();
    if done.is_empty() {
        return;
    }
    let mut arrived: HashMap<i32, slint::Image> = HashMap::new();
    {
        let mut st = app.state.borrow_mut();
        let ro = st.read_only();
        let mut pending = art.pending.borrow_mut();
        for (key, px) in done {
            pending.remove(&key);
            // A thumbnail lookup that started before the background cover
            // fill stored this track's cover answers "none" late: keep the
            // cover that is already there.
            if px.is_none() && st.browser.artworks.get(&key).is_some_and(|a| a.is_some()) {
                continue;
            }
            let img = px.map(slint::Image::from_rgba8);
            if let Some(img) = img.as_ref().filter(|_| key.0 == ro) {
                arrived.insert(key.1.0 as i32, img.clone());
            }
            st.browser.artworks.insert(key, img);
        }
    }
    // Only the rows that got a cover change (a full refresh would rebuild
    // the header under a running drag or an open menu).
    if arrived.is_empty() {
        return;
    }
    let rows = &app.browser.tracks;
    for i in 0..rows.len() {
        if let Some(mut r) = rows.get(i)
            && let Some(img) = arrived.get(&r.id)
        {
            r.artwork = img.clone();
            rows.set(i, r);
        }
    }
}

/// Loading a track changes two rows: the one that now carries the deck badge
/// and the one that had it. Rebuilding the whole list for that was the burst
/// `perf` saw on every load (the UI thread at three times its resting cost),
/// so this writes only the rows whose badge changed.
pub(crate) fn refresh_deck_marks(app: &App) {
    let loaded = {
        let st = app.state.borrow();
        let d = app.decks.borrow();
        if st.read_only() == d.source_is_stick() {
            d.loaded_decks()
        } else {
            Vec::new()
        }
    };
    let badges: Vec<i32> = {
        let st = app.state.borrow();
        st.browser
            .rows
            .iter()
            .map(|t| {
                loaded
                    .iter()
                    .find(|(id, _)| *id == t.id)
                    .map(|(_, d)| *d as i32 + 1)
                    .unwrap_or(0)
            })
            .collect()
    };
    let rows = &app.browser.tracks;
    for (i, badge) in badges.into_iter().enumerate() {
        let Some(mut row) = rows.get(i) else { break };
        if row.deck != badge {
            row.deck = badge;
            rows.set(i, row);
        }
    }
}

/// [Block 2] A new selection in the list: writes only the rows whose
/// selection mark or key distance (it follows the selected track) changed,
/// and the selection counters. A folder, a set (its flow follows the
/// selection) or a new match reference take the full projection.
pub(crate) fn refresh_selection(app: &App) {
    let full = {
        let st = app.state.borrow();
        st.explorer.open.is_some()
            || st.node_kind() == Some(NodeKind::Set)
            || app.browser.tracks.len() != st.browser.rows.len()
    };
    if full || super::sources::refresh_match_reference(app) {
        refresh_tracks(app);
        return;
    }
    let in_step = {
        let st = app.state.borrow();
        let b = &st.browser;
        let current_key = st
            .player
            .current
            .and_then(|id| b.rows.iter().find(|t| t.id == id))
            .and_then(|t| t.key);
        let rows = &app.browser.tracks;
        let mut in_step = true;
        for (i, t) in b.rows.iter().enumerate() {
            let Some(mut row) = rows.get(i) else { break };
            if row.id != t.id.0 as i32 {
                in_step = false;
                break;
            }
            let selected = b.selection.contains(&i);
            let distance = key_distance(current_key, t.key);
            if row.selected != selected || row.key_distance != distance {
                row.selected = selected;
                row.key_distance = distance;
                rows.set(i, row);
            }
        }
        if in_step {
            let ui = &app.ui;
            ui.set_has_selection(!b.selection.is_empty());
            ui.set_selection_count(b.selection.len() as i32);
            let total: f64 = b.rows.iter().map(|t| t.duration).sum();
            let size: u64 = b.rows.iter().map(|t| t.file_size).sum();
            ui.set_list_summary(
                crate::shell::list_summary(b.rows.len(), total, size, b.selection.len()).into(),
            );
        }
        in_step
    };
    if !in_step {
        // The table no longer matches the rows: project them in full.
        refresh_tracks(app);
        return;
    }
    super::sources::refresh(app);
}

/// Projects the current list into the table, header and set flow.
pub(crate) fn refresh_tracks(app: &App) {
    super::columns::refresh(app);
    if app.state.borrow().explorer.open.is_some() {
        crate::explorer::refresh_files(app);
    } else {
        refresh_list(app);
    }
    super::sources::refresh(app);
}

fn refresh_list(app: &App) {
    super::sources::refresh_match_reference(app);
    let ids: Vec<TrackId> = app
        .state
        .borrow()
        .browser
        .rows
        .iter()
        .map(|t| t.id)
        .collect();
    list_images(app, &ids);
    let st = app.state.borrow();
    let b = &st.browser;
    let current_key = st
        .player
        .current
        .and_then(|id| b.rows.iter().find(|t| t.id == id))
        .and_then(|t| t.key);
    let kind = st.node_kind();
    let loaded = {
        let d = app.decks.borrow();
        if st.read_only() == d.source_is_stick() {
            d.loaded_decks()
        } else {
            Vec::new()
        }
    };
    let played = app.recorder.borrow().played.clone();
    let played_at = app.recorder.borrow().played_at.clone();
    let entries = match (b.node, kind) {
        (Some(n), Some(NodeKind::Set)) => st.src().entries(n).unwrap_or_default(),
        _ => vec![],
    };
    let show_match = super::match_shown(&st);
    // [60] STEMS column: the cache (one file check per track, remembered)
    // and the stems-ahead batch.
    // [28] On a stick: whether the stick carries each track's stems.
    let on_stick: Option<Vec<bool>> = st
        .stick_root()
        .map(|root| b.rows.iter().map(|t| od_devices::stems_on_stick(root, &t.content_hash)).collect());
    let stems: Vec<(&'static str, String)> = if let Some(on) = on_stick.as_ref().filter(|_| super::stems_shown(&st)) {
        on.iter()
            .map(|&s| {
                if s {
                    ("on-stick", od_i18n::tr("ON STICK").to_string())
                } else {
                    ("not-on-stick", od_i18n::tr("NONE").to_string())
                }
            })
            .collect()
    } else if super::stems_shown(&st) && !st.read_only() {
        let decks = app.decks.borrow();
        let cache = decks.stem_cache();
        b.rows
            .iter()
            .map(|t| {
                let cached = crate::stems_batch::cached(&cache, &t.content_hash);
                // A deck separating the track itself counts too.
                let state = match (decks.stem_running(t.id), decks.stem_waiting(t.id)) {
                    (Some(p), _) if !cached => crate::stems_batch::TrackStems::Running(p),
                    (_, true) if !cached => crate::stems_batch::TrackStems::Queued,
                    _ => crate::stems_batch::track_state(t.id, cached),
                };
                state.view()
            })
            .collect()
    } else {
        vec![("", String::new()); b.rows.len()]
    };
    let matches: Vec<super::filter::Match> = b
        .rows
        .iter()
        .map(|t| super::filter::match_with(b.match_ref.as_ref().filter(|_| show_match), t.bpm, t.key))
        .collect();
    let rows: Vec<TrackRow> = b
        .rows
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let user_tags = b
                .user_tags
                .get(&t.id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut row = TrackRowView {
                preview: b
                    .previews
                    .get(&(st.read_only(), t.id))
                    .cloned()
                    .unwrap_or_default(),
                artwork: b
                    .artworks
                    .get(&(st.read_only(), t.id))
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
                id: t.id.0 as i32,
                position: i as i32 + 1,
                key: st.key_text(t).into(),
                key_distance: key_distance(current_key, t.key),
                selected: b.selection.contains(&i),
                deck: loaded
                    .iter()
                    .find(|(id, _)| *id == t.id)
                    .map(|(_, d)| *d as i32 + 1)
                    .unwrap_or(0),
            }
            .library(t, user_tags);
            if kind == Some(NodeKind::Set) {
                row.genre = entries
                    .get(i)
                    .map(|e| e.note.clone())
                    .unwrap_or_default()
                    .into();
            }
            row.match_score = matches[i].score;
            row.match_tip = matches[i].tip(b.match_ref.as_ref()).into();
            row.stems = stems[i].0.into();
            row.stems_text = stems[i].1.clone().into();
            row.played = !st.read_only() && played.contains(&t.id);
            row.played_at = if st.read_only() {
                SharedString::new()
            } else {
                played_at.get(&t.id).cloned().unwrap_or_default().into()
            };
            row
        })
        .collect();
    let total: f64 = b.rows.iter().map(|t| t.duration).sum();
    app.browser.tracks.sync(rows, same_row);
    let ui = &app.ui;
    ui.set_missing_count(
        st.lib
            .conn()
            .query_row("SELECT count(*) FROM track WHERE missing = 1", [], |r| {
                r.get::<_, i32>(0)
            })
            .unwrap_or(0),
    );
    ui.set_sort_column(b.sort.clone().into());
    ui.set_sort_descending(b.descending);
    ui.set_has_selection(!b.selection.is_empty());
    ui.set_selection_count(b.selection.len() as i32);
    let special = b.special.as_ref().map(|sp| match sp {
        super::Special::TagList => (od_i18n::tr("Tag list").to_string(), "taglist"),
        super::Special::Similar => (similar_title(&st), "similar"),
        super::Special::History(name) => (name.clone(), "history"),
        super::Special::Duplicates => (od_i18n::tr("Duplicate tracks").to_string(), "duplicates"),
        super::Special::Auto(key) => (super::auto::list_name(&b.auto.lists, key), "auto"),
        super::Special::Created => (od_i18n::tr("Created").to_string(), "created"),
    });
    if b.special == Some(super::Special::Duplicates) {
        ui.set_duplicate_groups(
            st.lib
                .find_duplicates()
                .map(|g| g.len() as i32)
                .unwrap_or(0),
        );
    }
    let size: u64 = b.rows.iter().map(|t| t.file_size).sum();
    ui.set_list_summary(
        crate::shell::list_summary(b.rows.len(), total, size, b.selection.len()).into(),
    );
    let (title, kind_str) = match (b.node.and_then(|n| st.src().node(n).ok()), &b.stick) {
        _ if special.is_some() => special.clone().unwrap_or_default(),
        (Some(n), _) => (n.name.clone(), n.kind.as_str()),
        (None, Some((i, _))) => (
            b.sticks.get(*i).map(|s| s.0.clone()).unwrap_or_default(),
            "stick",
        ),
        (None, None) => (od_i18n::tr("All tracks").to_string(), "all"),
    };
    ui.set_node_title(title.clone().into());
    ui.set_node_kind(kind_str.into());
    ui.set_stick_open(st.stick_root().is_some());
    if let Some(root) = st.stick_root() {
        let (club, native) = od_devices::stick_formats(root);
        let compat = st
            .devices
            .statuses
            .iter()
            .find(|s| s.volume.as_ref().is_some_and(|v| v.mount_point == root))
            .is_some_and(|s| s.device.formats.club_usb_compat);
        ui.set_stick_club(club);
        ui.set_stick_compat(compat);
        ui.set_stick_native(native);
        let with = on_stick.as_ref().map(|v| v.iter().filter(|s| **s).count()).unwrap_or(0);
        ui.set_stick_stems(od_i18n::trf("STEMS ON THE STICK {} OF {}", &[&with, &b.rows.len()]).into());
    }
    ui.set_node_sub(
        od_i18n::trf("{} TRACKS  ·  {}", &[&b.rows.len(), &format::time(total)]).into(),
    );
    ui.set_read_only(st.read_only());
    ui.set_reorderable(super::reorderable(&st));
    ui.set_filter(b.filter.view(b.reference.as_ref()));
    ui.set_filter_open(b.filter_open);
    ui.set_register_target(
        if kind_str == "all" || special.is_some() || st.read_only() {
            SharedString::new()
        } else {
            title.to_uppercase().into()
        },
    );
    if kind == Some(NodeKind::Smart) {
        let rule = b
            .node
            .and_then(|n| st.src().node(n).ok())
            .and_then(|n| n.smart_rule);
        ui.set_smart_rule_text(
            rule.map(|r| smart_text::format(&r))
                .unwrap_or_default()
                .into(),
        );
    }
    if let (Some(n), Some(NodeKind::Set)) = (b.node, kind) {
        if let Ok(flow) = st.src().set_flow(n) {
            let c = super::flow::chart(&flow, st.settings.key_notation());
            ui.set_flow(model(c.points));
            ui.set_flow_warnings(model(c.warnings));
            ui.set_flow_bpm_low(c.bpm_low.into());
            ui.set_flow_bpm_high(c.bpm_high.into());
            ui.set_flow_total(format::time(flow.total_duration).into());
        }
        ui.set_flow_selected(b.flow_selected.map(|i| i as i32).unwrap_or(-1));
        ui.set_flow_pair(b.flow_pair.map(|i| i as i32).unwrap_or(-1));
        let note = b
            .flow_selected
            .and_then(|i| entries.get(i))
            .map(|e| e.note.clone())
            .unwrap_or_default();
        ui.set_transition_note(note.into());
        let backups: Vec<String> = b
            .flow_selected
            .and_then(|i| entries.get(i))
            .map(|e| {
                e.backups
                    .iter()
                    .filter_map(|t| st.src().track(*t).ok())
                    .map(|t| t.tags.title)
                    .collect()
            })
            .unwrap_or_default();
        ui.set_set_backups_text(if backups.is_empty() {
            SharedString::new()
        } else {
            backups.join("  ·  ").into()
        });
        let start = st
            .src()
            .node(n)
            .ok()
            .and_then(|n| n.set_meta)
            .and_then(|m| m.planned_start)
            .unwrap_or_default();
        ui.set_set_planned_start(start.into());
    }
}

/// Title of the Similar list: the track it follows.
fn similar_title(st: &AppState) -> String {
    match st.browser.similar_track.and_then(|t| st.lib.track(t).ok()) {
        Some(t) => od_i18n::trf("Fits after {}", &[&t.tags.title]),
        None => od_i18n::tr("Similar tracks").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct R(&'static str, f64, &'static str);
    impl SortFields for R {
        fn title(&self) -> &str {
            self.0
        }
        fn artist(&self) -> &str {
            ""
        }
        fn genre(&self) -> &str {
            ""
        }
        fn bpm(&self) -> Option<f64> {
            Some(self.1)
        }
        fn key(&self) -> Option<od_core::MusicalKey> {
            None
        }
        fn rating(&self) -> u8 {
            0
        }
        fn duration(&self) -> f64 {
            self.1
        }
        fn date_added(&self) -> &str {
            self.2
        }
    }

    #[test]
    fn sorting() {
        let mut v = vec![
            R("beta", 124.0, "2"),
            R("Alpha", 128.0, "1"),
            R("gamma", 120.0, "3"),
        ];
        sort_rows(&mut v, "title", false, &[], KeyOrder::Circle);
        assert_eq!(
            v.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["Alpha", "beta", "gamma"]
        );
        sort_rows(&mut v, "bpm", true, &[], KeyOrder::Circle);
        assert_eq!(
            v.iter().map(|r| r.1).collect::<Vec<_>>(),
            [128.0, 124.0, 120.0]
        );
        sort_rows(&mut v, "date_added", false, &[], KeyOrder::Circle);
        assert_eq!(v.iter().map(|r| r.2).collect::<Vec<_>>(), ["1", "2", "3"]);
        // "position" keeps the order.
        sort_rows(&mut v, "position", true, &[], KeyOrder::Circle);
        assert_eq!(v.iter().map(|r| r.2).collect::<Vec<_>>(), ["1", "2", "3"]);
        // MATCH ranks by the fit with the reference: the closest tempo first.
        sort_rows_with(&mut v, "match", true, &[], KeyOrder::Circle, &|r: &R| -(r.1 - 125.0).abs());
        assert_eq!(v.iter().map(|r| r.1).collect::<Vec<_>>(), [124.0, 128.0, 120.0]);
        assert!(default_descending("match") && sort_key_known("match"));
        assert!(default_descending("bpm") && !default_descending("title"));
    }

    struct Keyed(od_core::MusicalKey);
    impl SortFields for Keyed {
        fn title(&self) -> &str {
            ""
        }
        fn artist(&self) -> &str {
            ""
        }
        fn genre(&self) -> &str {
            ""
        }
        fn bpm(&self) -> Option<f64> {
            None
        }
        fn key(&self) -> Option<od_core::MusicalKey> {
            Some(self.0)
        }
        fn rating(&self) -> u8 {
            0
        }
        fn duration(&self) -> f64 {
            0.0
        }
        fn date_added(&self) -> &str {
            ""
        }
    }

    /// Circle-of-fifths order runs 1A, 1B, 2A … 12B in the column's ring;
    /// alphabetical follows the text shown (Camelot: "10A" before "9A").
    #[test]
    fn key_column_sorts_by_circle_or_alphabet() {
        let camelot: Vec<_> = ["10A", "9A", "2B", "9B", "2A"]
            .iter()
            .map(|k| od_core::MusicalKey::parse(k).unwrap())
            .collect();
        let shown = |v: &[Keyed]| {
            v.iter()
                .map(|r| r.0.format(od_core::KeyNotation::Camelot))
                .collect::<Vec<_>>()
        };
        let mut v: Vec<Keyed> = camelot.iter().copied().map(Keyed).collect();
        sort_rows(&mut v, "key", false, &[], KeyOrder::Circle);
        assert_eq!(shown(&v), ["2A", "2B", "9A", "9B", "10A"]);
        let mut v: Vec<Keyed> = camelot.iter().copied().map(Keyed).collect();
        sort_rows(
            &mut v,
            "key",
            false,
            &[],
            KeyOrder::Alphabetical(od_core::KeyNotation::Camelot),
        );
        assert_eq!(shown(&v), ["10A", "2A", "2B", "9A", "9B"]);
        let mut v: Vec<Keyed> = camelot.iter().copied().map(Keyed).collect();
        sort_rows(
            &mut v,
            "key",
            false,
            &[],
            KeyOrder::Alphabetical(od_core::KeyNotation::Musical),
        );
        let names: Vec<_> = v
            .iter()
            .map(|r| r.0.format(od_core::KeyNotation::Musical).to_lowercase())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn energy_is_scaled_to_the_set() {
        use super::super::flow::normalize_energy;
        let mut e = [0.2f32, 0.4, 0.6];
        normalize_energy(&mut e);
        assert!((e[0] - 0.15).abs() < 1e-6 && (e[2] - 1.0).abs() < 1e-6);
        let mut flat = [0.3f32, 0.3];
        normalize_energy(&mut flat);
        assert_eq!(flat, [0.3, 0.3]);
    }

    #[test]
    fn rows_compare_without_pixels() {
        let a = TrackRow {
            id: 1,
            title: "x".into(),
            ..Default::default()
        };
        let mut b = a.clone();
        assert!(same_row(&a, &b));
        b.selected = true;
        assert!(!same_row(&a, &b));
        assert_eq!(key_distance(None, None), -1);
    }
}
