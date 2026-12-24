//! Tracks, their analysis data and cues.

use crate::blob;
use crate::journal::EntityState;
use crate::{Library, LibraryError, NOW, Result, record_change};
use od_core::{
    AudioFormat, Beatgrid, ContentHash, Cue, CueColor, CueKind, DataSource, MusicalKey, Phrase,
    PhraseMood, TrackAnalysis, TrackId, TrackTags,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::path::{Path, PathBuf};

/// A track to add to the library.
#[derive(Clone, Debug)]
pub struct NewTrack {
    pub path: PathBuf,
    pub content_hash: ContentHash,
    pub file_size: u64,
    pub format: Option<AudioFormat>,
    pub duration: f64,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub tags: TrackTags,
    pub artwork: Option<(Vec<u8>, String)>,
}

/// A track as stored in the library.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrackRecord {
    pub id: TrackId,
    pub path: PathBuf,
    pub content_hash: ContentHash,
    pub file_size: u64,
    pub format: Option<AudioFormat>,
    pub duration: f64,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub tags: TrackTags,
    pub date_added: String,
    pub play_count: u32,
    pub last_played: Option<String>,
    pub missing: bool,
    pub bpm: Option<f64>,
    pub key: Option<MusicalKey>,
    pub analysis_version: u32,
}

/// One play in a history list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HistoryPlay {
    /// History list (one per performance session or imported player history).
    pub session: String,
    pub played_at: String,
    /// `None` if the track was removed from the library since.
    pub track: Option<TrackId>,
    /// "opendjdecks" or "device".
    pub source: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    DateAdded,
    Title,
    Artist,
    Album,
    Genre,
    Bpm,
    Key,
    Rating,
    Duration,
    PlayCount,
}

impl SortKey {
    fn column(self) -> &'static str {
        match self {
            SortKey::DateAdded => "date_added",
            SortKey::Title => "title COLLATE NOCASE",
            SortKey::Artist => "artist COLLATE NOCASE",
            SortKey::Album => "album COLLATE NOCASE",
            SortKey::Genre => "genre COLLATE NOCASE",
            SortKey::Bpm => "bpm",
            SortKey::Key => "musical_key",
            SortKey::Rating => "rating",
            SortKey::Duration => "duration",
            SortKey::PlayCount => "play_count",
        }
    }
}

pub(crate) const TRACK_COLUMNS: &str = "id, path, content_hash, file_size, format, duration, sample_rate, channels, \
     bit_rate, bits_per_sample, title, artist, album, genre, label, remixer, composer, comment, year, \
     track_number, rating, color, date_added, play_count, last_played, missing, bpm, musical_key, \
     analysis_version";

pub(crate) fn track_from_row(r: &Row) -> rusqlite::Result<TrackRecord> {
    let format: Option<String> = r.get(4)?;
    let color: Option<String> = r.get(21)?;
    let key: Option<String> = r.get(27)?;
    Ok(TrackRecord {
        id: TrackId(r.get(0)?),
        path: PathBuf::from(r.get::<_, String>(1)?),
        content_hash: ContentHash(r.get(2)?),
        file_size: r.get::<_, i64>(3)? as u64,
        format: format.as_deref().and_then(AudioFormat::parse),
        duration: r.get(5)?,
        sample_rate: r.get(6)?,
        channels: r.get(7)?,
        bit_rate: r.get(8)?,
        bits_per_sample: r.get(9)?,
        tags: TrackTags {
            title: r.get(10)?,
            artist: r.get(11)?,
            album: r.get(12)?,
            genre: r.get(13)?,
            label: r.get(14)?,
            remixer: r.get(15)?,
            composer: r.get(16)?,
            comment: r.get(17)?,
            year: r.get(18)?,
            track_number: r.get(19)?,
            rating: r.get(20)?,
            color: color.as_deref().and_then(CueColor::from_hex),
        },
        date_added: r.get(22)?,
        play_count: r.get(23)?,
        last_played: r.get(24)?,
        missing: r.get(25)?,
        bpm: r.get(26)?,
        key: key.as_deref().and_then(MusicalKey::parse),
        analysis_version: r.get(28)?,
    })
}

fn key_text(k: Option<MusicalKey>) -> Option<String> {
    k.map(|k| k.format(od_core::KeyNotation::Camelot))
}

fn write_tags(conn: &Connection, id: TrackId, t: &TrackTags) -> Result<()> {
    let n = conn.execute(
        "UPDATE track SET title=?2, artist=?3, album=?4, genre=?5, label=?6, remixer=?7, composer=?8,
            comment=?9, year=?10, track_number=?11, rating=?12, color=?13 WHERE id=?1",
        params![
            id.0, t.title, t.artist, t.album, t.genre, t.label, t.remixer, t.composer, t.comment,
            t.year, t.track_number, t.rating.min(5), t.color.map(|c| c.to_hex())
        ],
    )?;
    if n == 0 {
        return Err(LibraryError::NotFound(format!("track {id}")));
    }
    Ok(())
}

pub(crate) fn read_tags(conn: &Connection, id: TrackId) -> Result<TrackTags> {
    Ok(get_track(conn, id)?.tags)
}

pub(crate) fn get_track(conn: &Connection, id: TrackId) -> Result<TrackRecord> {
    conn.query_row(
        &format!("SELECT {TRACK_COLUMNS} FROM track WHERE id = ?1"),
        [id.0],
        track_from_row,
    )
    .optional()?
    .ok_or_else(|| LibraryError::NotFound(format!("track {id}")))
}

pub(crate) fn read_cues(conn: &Connection, id: TrackId) -> Result<Vec<Cue>> {
    let mut stmt = conn.prepare_cached(
        "SELECT kind, slot, start, loop_end, label, color, source, active, trigger FROM cue
         WHERE track_id = ?1 ORDER BY kind, slot, start",
    )?;
    let rows = stmt.query_map([id.0], |r| {
        let kind: String = r.get(0)?;
        let slot: u8 = r.get(1)?;
        let color: Option<String> = r.get(5)?;
        let source: String = r.get(6)?;
        Ok(Cue {
            kind: if kind == "hot" {
                CueKind::Hot(slot)
            } else {
                CueKind::Memory
            },
            start: r.get(2)?,
            loop_end: r.get(3)?,
            label: r.get(4)?,
            color: color.as_deref().and_then(CueColor::from_hex),
            source: DataSource::parse(&source).unwrap_or(DataSource::Manual),
            active: r.get::<_, i64>(7)? != 0,
            trigger: r
                .get::<_, Option<String>>(8)?
                .as_deref()
                .and_then(od_core::CueTrigger::parse)
                .unwrap_or_default(),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn write_cues(conn: &Connection, id: TrackId, cues: &[Cue]) -> Result<()> {
    conn.execute("DELETE FROM cue WHERE track_id = ?1", [id.0])?;
    let mut stmt = conn.prepare_cached(
        "INSERT INTO cue (track_id, kind, slot, start, loop_end, label, color, source, active, trigger)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    for c in cues {
        let (kind, slot) = match c.kind {
            CueKind::Hot(s) => ("hot", s),
            CueKind::Memory => ("memory", 0),
        };
        stmt.execute(params![
            id.0,
            kind,
            slot,
            c.start,
            c.loop_end,
            c.label,
            c.color.map(|c| c.to_hex()),
            c.source.as_str(),
            (c.active && c.loop_end.is_some()) as i64,
            (c.trigger != od_core::CueTrigger::Cue).then(|| c.trigger.as_str())
        ])?;
    }
    Ok(())
}

/// The drop marked on a track, in seconds.
pub(crate) fn read_drop(conn: &Connection, id: TrackId) -> Result<Option<f64>> {
    Ok(conn
        .query_row("SELECT at FROM drop_marker WHERE track_id = ?1", [id.0], |r| r.get(0))
        .optional()?)
}

pub(crate) fn write_drop(conn: &Connection, id: TrackId, at: Option<f64>) -> Result<()> {
    match at {
        Some(t) => conn.execute(
            "INSERT OR REPLACE INTO drop_marker (track_id, at) VALUES (?1, ?2)",
            params![id.0, t.max(0.0)],
        )?,
        None => conn.execute("DELETE FROM drop_marker WHERE track_id = ?1", [id.0])?,
    };
    Ok(())
}

/// Beatgrid with its source, as stored.
pub(crate) fn read_grid(conn: &Connection, id: TrackId) -> Result<Option<(Beatgrid, DataSource)>> {
    let row: Option<(Option<Vec<u8>>, Option<String>, bool)> = conn
        .query_row(
            "SELECT grid, grid_source, grid_locked FROM analysis WHERE track_id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((Some(bytes), source, locked)) => Some((
            blob::decode_grid(&bytes, locked),
            source
                .as_deref()
                .and_then(DataSource::parse)
                .unwrap_or(DataSource::Analysis),
        )),
        _ => None,
    })
}

fn ensure_analysis_row(conn: &Connection, id: TrackId) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO analysis (track_id, version) VALUES (?1, 0)",
        [id.0],
    )?;
    Ok(())
}

/// The stored phrases of a track as written (empty when none).
pub(crate) fn read_phrases(conn: &Connection, id: TrackId) -> Result<Vec<Phrase>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT phrases FROM analysis WHERE track_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(match raw {
        Some(p) => serde_json::from_str(&p)?,
        None => Vec::new(),
    })
}

pub(crate) fn write_phrases(conn: &Connection, id: TrackId, phrases: &[Phrase]) -> Result<()> {
    ensure_analysis_row(conn, id)?;
    conn.execute(
        "UPDATE analysis SET phrases = ?2 WHERE track_id = ?1",
        params![id.0, serde_json::to_string(phrases)?],
    )?;
    Ok(())
}

pub(crate) fn write_grid(
    conn: &Connection,
    id: TrackId,
    grid: Option<&(Beatgrid, DataSource)>,
) -> Result<()> {
    ensure_analysis_row(conn, id)?;
    match grid {
        Some((g, src)) => {
            conn.execute(
                "UPDATE analysis SET grid = ?2, grid_source = ?3, grid_locked = ?4 WHERE track_id = ?1",
                params![id.0, blob::encode_grid(g), src.as_str(), g.locked],
            )?;
            conn.execute(
                "UPDATE track SET bpm = ?2 WHERE id = ?1",
                params![id.0, g.dominant_bpm()],
            )?;
        }
        None => {
            conn.execute(
                "UPDATE analysis SET grid = NULL, grid_source = NULL, grid_locked = 0 WHERE track_id = ?1",
                [id.0],
            )?;
            conn.execute("UPDATE track SET bpm = NULL WHERE id = ?1", [id.0])?;
        }
    }
    Ok(())
}

pub(crate) fn read_key(conn: &Connection, id: TrackId) -> Result<Option<(MusicalKey, DataSource)>> {
    let key: Option<String> = conn
        .query_row("SELECT musical_key FROM track WHERE id = ?1", [id.0], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    let source: Option<String> = conn
        .query_row(
            "SELECT key_source FROM analysis WHERE track_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(key.as_deref().and_then(MusicalKey::parse).map(|k| {
        (
            k,
            source
                .as_deref()
                .and_then(DataSource::parse)
                .unwrap_or(DataSource::Analysis),
        )
    }))
}

pub(crate) fn write_key(
    conn: &Connection,
    id: TrackId,
    key: Option<(MusicalKey, DataSource)>,
) -> Result<()> {
    ensure_analysis_row(conn, id)?;
    conn.execute(
        "UPDATE track SET musical_key = ?2 WHERE id = ?1",
        params![id.0, key_text(key.map(|k| k.0))],
    )?;
    conn.execute(
        "UPDATE analysis SET key_source = ?2 WHERE track_id = ?1",
        params![id.0, key.map(|k| k.1.as_str())],
    )?;
    Ok(())
}

impl Library {
    /// Adds a track, or returns the existing id if the path is already known.
    pub fn add_track(&mut self, t: &NewTrack) -> Result<TrackId> {
        let path = t.path.to_string_lossy().into_owned();
        self.tx(|tx| {
            if let Some(id) = tx
                .query_row("SELECT id FROM track WHERE path = ?1", [&path], |r| r.get::<_, i64>(0))
                .optional()?
            {
                return Ok(TrackId(id));
            }
            tx.execute(
                &format!(
                    "INSERT INTO track (path, content_hash, file_size, format, duration, sample_rate,
                        channels, bit_rate, bits_per_sample, date_added)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, {NOW})"
                ),
                params![
                    path,
                    t.content_hash.0,
                    t.file_size as i64,
                    t.format.map(|f| f.as_str()),
                    t.duration,
                    t.sample_rate,
                    t.channels,
                    t.bit_rate,
                    t.bits_per_sample
                ],
            )?;
            let id = TrackId(tx.last_insert_rowid());
            write_tags(tx, id, &t.tags)?;
            if let Some((data, media_type)) = &t.artwork {
                tx.execute(
                    "INSERT INTO artwork (track_id, media_type, data) VALUES (?1, ?2, ?3)",
                    params![id.0, media_type, data],
                )?;
            }
            record_change(tx, "track_added", Some(id), None)?;
            Ok(id)
        })
    }

    pub fn track(&self, id: TrackId) -> Result<TrackRecord> {
        get_track(&self.conn, id)
    }

    pub fn track_by_path(&self, path: &std::path::Path) -> Result<Option<TrackRecord>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {TRACK_COLUMNS} FROM track WHERE path = ?1"),
                [path.to_string_lossy()],
                track_from_row,
            )
            .optional()?)
    }

    /// Every path in the library, in one query (to find files not yet in it).
    pub fn track_paths(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM track")?;
        Ok(stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn tracks_by_hash(&self, hash: &ContentHash) -> Result<Vec<TrackRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {TRACK_COLUMNS} FROM track WHERE content_hash = ?1"
        ))?;
        Ok(stmt
            .query_map([&hash.0], track_from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn track_count(&self) -> Result<u64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM track", [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// All tracks in the given order.
    pub fn tracks(&self, sort: SortKey, descending: bool) -> Result<Vec<TrackRecord>> {
        let dir = if descending { "DESC" } else { "ASC" };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TRACK_COLUMNS} FROM track ORDER BY {} {dir}, id {dir}",
            sort.column()
        ))?;
        Ok(stmt
            .query_map([], track_from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn tracks_by_ids(&self, ids: &[TrackId]) -> Result<Vec<TrackRecord>> {
        ids.iter().map(|&id| self.track(id)).collect()
    }

    /// Full-text search over title, artist, album, genre, label, remixer and
    /// comment. Every word must match as a prefix.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<TrackRecord>> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|w| {
                w.chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
            })
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{w}\"*"))
            .collect();
        if terms.is_empty() {
            let mut all = self.tracks(SortKey::DateAdded, true)?;
            all.truncate(limit);
            return Ok(all);
        }
        let cols = TRACK_COLUMNS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {cols} FROM track_fts f JOIN track t ON t.id = f.rowid
             WHERE track_fts MATCH ?1 ORDER BY rank LIMIT ?2"
        ))?;
        Ok(stmt
            .query_map(params![terms.join(" "), limit as i64], track_from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Reads the cover art of `ids` from the library file at `path` on a
    /// private read-only connection (for background threads), calling `f`
    /// per track that has one. Stops when `f` returns false.
    pub fn read_artworks(
        path: &Path,
        ids: &[TrackId],
        mut f: impl FnMut(TrackId, Vec<u8>) -> bool,
    ) -> Result<()> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut stmt = conn.prepare("SELECT data FROM artwork WHERE track_id = ?1")?;
        for id in ids {
            if let Some(data) = stmt
                .query_row([id.0], |r| r.get::<_, Vec<u8>>(0))
                .optional()?
            {
                if !f(*id, data) {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Tracks whose file is present but that have no cover art: (id, path).
    pub fn tracks_without_artwork(&self) -> Result<Vec<(TrackId, PathBuf)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM track WHERE missing = 0 AND id NOT IN (SELECT track_id FROM artwork)")?;
        let rows = stmt.query_map([], |r| Ok((TrackId(r.get(0)?), PathBuf::from(r.get::<_, String>(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores cover art for a track that has none yet (an existing picture
    /// is kept). Returns whether it was stored.
    pub fn set_artwork_if_missing(
        &mut self,
        id: TrackId,
        data: &[u8],
        media_type: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO artwork (track_id, media_type, data) VALUES (?1, ?2, ?3)",
            params![id.0, media_type, data],
        )?;
        Ok(n > 0)
    }

    /// Stores or replaces cover art for a track in the library.
    pub fn set_artwork(&mut self, id: TrackId, data: &[u8], media_type: &str) -> Result<()> {
        self.tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO artwork (track_id, media_type, data) VALUES (?1, ?2, ?3)",
                params![id.0, media_type, data],
            )?;
            record_change(tx, "tags", Some(id), None)
        })
    }

    /// Removes stored cover art for a track from the library.
    pub fn remove_artwork(&mut self, id: TrackId) -> Result<()> {
        self.tx(|tx| {
            tx.execute("DELETE FROM artwork WHERE track_id = ?1", [id.0])?;
            record_change(tx, "tags", Some(id), None)
        })
    }

    pub fn artwork(&self, id: TrackId) -> Result<Option<(Vec<u8>, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data, media_type FROM artwork WHERE track_id = ?1",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Removes a track from the library (the file is not touched).
    pub fn remove_track(&mut self, id: TrackId) -> Result<()> {
        self.tx(|tx| {
            // Record the change for every playlist that contained it, so that
            // sticks holding those playlists get updated.
            let nodes: Vec<i64> = tx
                .prepare("SELECT DISTINCT node_id FROM entry WHERE track_id = ?1")?
                .query_map([id.0], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            tx.execute("DELETE FROM track WHERE id = ?1", [id.0])?;
            for n in nodes {
                record_change(tx, "entries", None, Some(crate::NodeId(n)))?;
            }
            record_change(tx, "track_removed", Some(id), None)
        })
    }

    pub fn cues(&self, id: TrackId) -> Result<Vec<Cue>> {
        read_cues(&self.conn, id)
    }

    /// The drop you marked on the track (seconds), if any.
    pub fn drop_marker(&self, id: TrackId) -> Result<Option<f64>> {
        read_drop(&self.conn, id)
    }

    /// User edit: marks the drop at `at` seconds, or clears it (`None`).
    /// [`Library::analysis`] then gives phrases with the drop in them.
    pub fn set_drop_marker(&mut self, id: TrackId, at: Option<f64>) -> Result<()> {
        let label = if at.is_some() { "Mark the drop" } else { "Clear the drop" };
        self.edit(label, vec![EntityState::Drop { track: id, at }])
    }

    /// Marks the track as rendered from CREATE (the CREATED list). Not an
    /// edit: the mark goes with the track, never with its tags.
    pub fn mark_created(&mut self, id: TrackId) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO created_track (track_id) VALUES (?1)",
            [id.0],
        )?;
        Ok(())
    }

    /// The tracks rendered from CREATE, newest first.
    pub fn created_tracks(&self) -> Result<Vec<TrackRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {TRACK_COLUMNS} FROM track WHERE id IN (SELECT track_id FROM created_track) \
             ORDER BY date_added DESC, id DESC"
        ))?;
        Ok(stmt
            .query_map([], track_from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn beatgrid(&self, id: TrackId) -> Result<Option<Beatgrid>> {
        Ok(read_grid(&self.conn, id)?.map(|(g, _)| g))
    }

    pub fn beatgrid_with_source(&self, id: TrackId) -> Result<Option<(Beatgrid, DataSource)>> {
        read_grid(&self.conn, id)
    }

    pub fn key_with_source(&self, id: TrackId) -> Result<Option<(MusicalKey, DataSource)>> {
        read_key(&self.conn, id)
    }

    /// User edit: replace tags.
    pub fn set_tags(&mut self, id: TrackId, tags: TrackTags) -> Result<()> {
        self.edit("Edit tags", vec![EntityState::Tags { track: id, tags }])
    }

    /// User edit: replace all cues of a track.
    pub fn set_cues(&mut self, id: TrackId, mut cues: Vec<Cue>) -> Result<()> {
        for c in &mut cues {
            c.source = DataSource::Manual;
        }
        self.edit("Edit cues", vec![EntityState::Cues { track: id, cues }])
    }

    /// User edit: replace the beatgrid (marks it as manual).
    pub fn set_beatgrid(&mut self, id: TrackId, grid: Beatgrid) -> Result<()> {
        self.edit(
            "Edit beatgrid",
            vec![EntityState::Grid {
                track: id,
                grid: Some((grid, DataSource::Manual)),
            }],
        )
    }

    /// User edit: replace the phrases of a track (phrase edit). The list is
    /// normalized ([`od_core::normalize_phrases`]) before it is stored, so
    /// readers, sticks and undo all see DJ-readable sections.
    pub fn set_phrases(&mut self, id: TrackId, phrases: &[Phrase]) -> Result<()> {
        let phrases = od_core::normalize_phrases(phrases);
        self.edit(
            "Edit phrases",
            vec![EntityState::Phrases { track: id, phrases }],
        )
    }

    /// User edit: set or clear the key (marks it as manual).
    pub fn set_key(&mut self, id: TrackId, key: Option<MusicalKey>) -> Result<()> {
        self.edit(
            "Edit key",
            vec![EntityState::Key {
                track: id,
                key: key.map(|k| (k, DataSource::Manual)),
            }],
        )
    }

    /// Stores an analysis result. Beatgrid and key are only replaced when the
    /// stored data has the same or lower priority than `source` and the grid
    /// is not locked; a track rendered from CREATE never takes a key from
    /// analysis. Waveform, phrases, loudness and energy are always
    /// replaced. Not journaled (not a user edit).
    pub fn store_analysis(
        &mut self,
        id: TrackId,
        a: &TrackAnalysis,
        source: DataSource,
    ) -> Result<()> {
        self.tx(|tx| {
            ensure_analysis_row(tx, id)?;
            let existing = read_grid(tx, id)?;
            let replace_grid = !a.beatgrid.is_empty()
                && existing
                    .as_ref()
                    .is_none_or(|(g, s)| !g.locked && *s <= source);
            if replace_grid {
                write_grid(tx, id, Some(&(a.beatgrid.clone(), source)))?;
            }
            let existing_key = read_key(tx, id)?;
            // [81] A track rendered from CREATE keeps the key CREATE gave it,
            // or none: a key analysed from a few notes or a drum loop is a guess.
            let created: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM created_track WHERE track_id = ?1)",
                [id.0],
                |r| r.get(0),
            )?;
            if a.key.is_some() && !created && existing_key.is_none_or(|(_, s)| s <= source) {
                write_key(tx, id, a.key.map(|k| (k, source)))?;
            }
            tx.execute(
                "UPDATE analysis SET version = ?2, waveform = ?3, waveform_rate = ?4, phrases = ?5,
                    phrase_mood = ?6, loudness = ?7, peak = ?8, energy = ?9, confidence = ?10
                    WHERE track_id = ?1",
                params![
                    id.0,
                    a.analysis_version,
                    blob::encode_waveform(&a.waveform),
                    a.waveform.columns_per_second,
                    serde_json::to_string(&a.phrases)?,
                    serde_json::to_string(&a.phrase_mood)?,
                    a.loudness_lufs,
                    a.peak,
                    blob::encode_f32s(&a.energy),
                    a.confidence.map(|c| serde_json::to_string(&c)).transpose()?
                ],
            )?;
            tx.execute(
                "UPDATE track SET analysis_version = ?2 WHERE id = ?1",
                params![id.0, a.analysis_version],
            )?;
            record_change(tx, "analysis", Some(id), None)
        })
    }

    /// Stores imported cues: replaces cues that came from analysis or an
    /// earlier import; manual cues are kept.
    pub fn store_imported_cues(&mut self, id: TrackId, cues: &[Cue]) -> Result<()> {
        self.tx(|tx| {
            let mut kept: Vec<Cue> = read_cues(tx, id)?
                .into_iter()
                .filter(|c| c.source == DataSource::Manual)
                .collect();
            for c in cues {
                let taken = kept
                    .iter()
                    .any(|k| matches!(k.kind, CueKind::Hot(_)) && k.kind == c.kind);
                if !taken {
                    kept.push(Cue {
                        source: DataSource::Imported,
                        ..c.clone()
                    });
                }
            }
            write_cues(tx, id, &kept)?;
            record_change(tx, "cues", Some(id), None)
        })
    }

    /// Loads the full analysis of a track (empty defaults if not analysed).
    /// The phrases every reader sees (normalized, with the drop you marked),
    /// as [`Library::analysis`] gives them, without reading the waveform.
    pub fn phrases(&self, id: TrackId) -> Result<Vec<Phrase>> {
        let phrases = od_core::normalize_phrases(&read_phrases(&self.conn, id)?);
        if phrases.is_empty() {
            return Ok(phrases);
        }
        let grid = self.beatgrid(id)?.unwrap_or_default();
        Ok(match read_drop(&self.conn, id)?.and_then(|t| grid.nearest_beat(t)) {
            Some(beat) => od_core::mark_drop(&phrases, beat as u32),
            None => phrases,
        })
    }

    pub fn analysis(&self, id: TrackId) -> Result<TrackAnalysis> {
        let row = self
            .conn
            .query_row(
                "SELECT version, waveform, waveform_rate, phrases, phrase_mood, loudness, peak, energy,
                    confidence
                 FROM analysis WHERE track_id = ?1",
                [id.0],
                |r| {
                    Ok((
                        r.get::<_, u32>(0)?,
                        r.get::<_, Option<Vec<u8>>>(1)?,
                        r.get::<_, Option<f64>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<f32>>(5)?,
                        r.get::<_, Option<f32>>(6)?,
                        r.get::<_, Option<Vec<u8>>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                    ))
                },
            )
            .optional()?;
        let mut a = TrackAnalysis::default();
        if let Some((version, wf, rate, phrases, mood, loudness, peak, energy, confidence)) = row {
            // Unreadable confidence is only a missing hint, never an error.
            a.confidence = confidence.and_then(|c| serde_json::from_str(&c).ok());
            a.analysis_version = version;
            if let Some(wf) = wf {
                a.waveform =
                    blob::decode_waveform(&wf, rate.unwrap_or(od_core::Waveform::DETAIL_RATE));
            }
            if let Some(p) = phrases {
                // Stored phrases may come from older analyses or an
                // import; readers always get DJ-readable sections.
                a.phrases = od_core::normalize_phrases(&serde_json::from_str::<Vec<Phrase>>(&p)?);
            }
            if let Some(m) = mood {
                a.phrase_mood = serde_json::from_str::<PhraseMood>(&m)?;
            }
            a.loudness_lufs = loudness;
            a.peak = peak.unwrap_or(0.0);
            a.energy = energy.map(|e| blob::decode_f32s(&e)).unwrap_or_default();
        }
        a.beatgrid = self.beatgrid(id)?.unwrap_or_default();
        // The drop you marked is part of the phrases every reader sees.
        if let Some(beat) = read_drop(&self.conn, id)?
            .and_then(|t| a.beatgrid.nearest_beat(t))
            .filter(|_| !a.phrases.is_empty())
        {
            a.phrases = od_core::mark_drop(&a.phrases, beat as u32);
        }
        let key = read_key(&self.conn, id)?;
        a.key = key.map(|k| k.0);
        // A key or grid you set (or locked, or imported) is not a guess.
        if let Some(c) = a.confidence.as_mut() {
            if key.is_some_and(|(_, s)| s != DataSource::Analysis) {
                c.key = 1.0;
                c.key_alt = None;
            }
            let grid = read_grid(&self.conn, id)?;
            if grid.is_some_and(|(g, s)| g.locked || s != DataSource::Analysis) {
                c.grid = 1.0;
                c.bpm_alt = None;
            }
        }
        Ok(a)
    }

    /// Tracks whose analysis is older than `version` (or missing).
    pub fn tracks_needing_analysis(&self, version: u32) -> Result<Vec<TrackId>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM track WHERE analysis_version < ?1 AND missing = 0 ORDER BY id",
        )?;
        Ok(stmt
            .query_map([version], |r| Ok(TrackId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_missing(&mut self, id: TrackId, missing: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE track SET missing = ?2 WHERE id = ?1",
            params![id.0, missing],
        )?;
        Ok(())
    }

    /// Points a track at a new file location (relocation, consolidation).
    pub fn set_track_path(&mut self, id: TrackId, path: &std::path::Path) -> Result<()> {
        self.tx(|tx| {
            tx.execute(
                "UPDATE track SET path = ?2, missing = 0 WHERE id = ?1",
                params![id.0, path.to_string_lossy()],
            )?;
            record_change(tx, "path", Some(id), None)
        })
    }


    /// A file or folder was moved or renamed outside the app: the tracks at
    /// `old` (a file) or below it (a folder) now point at `new`. They keep
    /// their id, analysis, cues and playlists. A track whose new path is
    /// already in the library is left alone. Each moved track is logged as a
    /// `path` change. Returns the tracks moved.
    pub fn rename_track_path(&mut self, old: &Path, new: &Path) -> Result<Vec<TrackId>> {
        let old_text = old.to_string_lossy().into_owned();
        self.tx(|tx| {
            let rows: Vec<(i64, String)> = tx
                .prepare(
                    "SELECT id, path FROM track WHERE path = ?1 \
                     OR substr(path, 1, length(?1) + 1) = ?1 || '/'",
                )?
                .query_map([&old_text], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut moved = Vec::new();
            for (id, path) in rows {
                let Ok(rest) = Path::new(&path).strip_prefix(old) else {
                    continue;
                };
                let moved_to = if rest.as_os_str().is_empty() {
                    new.to_path_buf()
                } else {
                    new.join(rest)
                };
                let target = moved_to.to_string_lossy().into_owned();
                let taken: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM track WHERE path = ?1)",
                    [&target],
                    |r| r.get(0),
                )?;
                if taken {
                    continue;
                }
                tx.execute(
                    "UPDATE track SET path = ?2, missing = 0 WHERE id = ?1",
                    params![id, target],
                )?;
                record_change(tx, "path", Some(TrackId(id)), None)?;
                moved.push(TrackId(id));
            }
            Ok(moved)
        })
    }

    /// The ids of the tracks at `path`, or below it when it is a folder
    /// (`prefix` is `path` followed by /).
    pub fn tracks_at_or_under(&self, path: &str, prefix: &str) -> Result<Vec<TrackId>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM track WHERE path = ?1 OR substr(path, 1, length(?2)) = ?2",
        )?;
        Ok(stmt
            .query_map(params![path, prefix], |r| r.get::<_, i64>(0).map(TrackId))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Mean analysed energy (0..=1) of every analysed track. Reads only the
    /// energy curves, not waveforms.
    pub fn energy_means(&self) -> Result<std::collections::HashMap<TrackId, f32>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT track_id, energy FROM analysis WHERE energy IS NOT NULL")?;
        let mut out = std::collections::HashMap::new();
        for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))? {
            let (id, bytes) = row?;
            let e = blob::decode_f32s(&bytes);
            if !e.is_empty() {
                out.insert(TrackId(id), e.iter().sum::<f32>() / e.len() as f32);
            }
        }
        Ok(out)
    }

    /// History lists, newest first: (session, first play, number of plays).
    pub fn history_sessions(&self) -> Result<Vec<(String, String, u32)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT session, min(played_at), count(*) FROM history GROUP BY session ORDER BY min(played_at) DESC",
        )?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Plays in play order; one session or (for `None`) the most recent
    /// `limit` plays of all sessions.
    pub fn history(&self, session: Option<&str>, limit: usize) -> Result<Vec<HistoryPlay>> {
        let row = |r: &Row| {
            Ok(HistoryPlay {
                session: r.get(0)?,
                played_at: r.get(1)?,
                track: r.get::<_, Option<i64>>(2)?.map(TrackId),
                source: r.get(3)?,
            })
        };
        let mut out: Vec<HistoryPlay> = match session {
            Some(s) => self
                .conn
                .prepare_cached(
                    "SELECT session, played_at, track_id, source FROM history WHERE session = ?1
                     ORDER BY played_at, id LIMIT ?2",
                )?
                .query_map(params![s, limit as i64], row)?
                .collect::<rusqlite::Result<_>>()?,
            None => {
                let mut v: Vec<HistoryPlay> = self
                    .conn
                    .prepare_cached(
                        "SELECT session, played_at, track_id, source FROM history
                         ORDER BY played_at DESC, id DESC LIMIT ?1",
                    )?
                    .query_map([limit as i64], row)?
                    .collect::<rusqlite::Result<_>>()?;
                v.reverse();
                v
            }
        };
        out.truncate(limit);
        Ok(out)
    }

    /// Records a play from a performance or a device history.
    pub fn record_play(&mut self, id: TrackId, session: &str, source: &str) -> Result<()> {
        self.tx(|tx| {
            tx.execute(
                &format!("UPDATE track SET play_count = play_count + 1, last_played = {NOW} WHERE id = ?1"),
                [id.0],
            )?;
            tx.execute(
                &format!("INSERT INTO history (session, played_at, track_id, source) VALUES (?1, {NOW}, ?2, ?3)"),
                params![session, id.0, source],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
impl TrackRecord {
    /// An empty record for unit tests.
    pub(crate) fn test_default() -> Self {
        Self {
            id: TrackId(0),
            path: PathBuf::new(),
            content_hash: ContentHash(String::new()),
            file_size: 0,
            format: None,
            duration: 0.0,
            sample_rate: 0,
            channels: 2,
            bit_rate: None,
            bits_per_sample: None,
            tags: TrackTags::default(),
            date_added: String::new(),
            play_count: 0,
            last_played: None,
            missing: false,
            bpm: None,
            key: None,
            analysis_version: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::track;

    /// [Block 6] A moved file or folder keeps its tracks: same ids, new
    /// paths, a `path` change per track; a taken target is left alone.
    #[test]
    fn rename_track_path_moves_a_file_and_a_folder() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "a", None, None);
        let b = track(&mut lib, "b", None, None);
        let since = lib.change_seq().unwrap();
        let moved = lib
            .rename_track_path(Path::new("/music/a.mp3"), Path::new("/music/x.mp3"))
            .unwrap();
        assert_eq!(moved, vec![a]);
        assert_eq!(lib.track(a).unwrap().path, PathBuf::from("/music/x.mp3"));
        assert_eq!(lib.track(b).unwrap().path, PathBuf::from("/music/b.mp3"));
        let kinds: Vec<String> = lib.changes_since(since, 10).unwrap().into_iter().map(|c| c.1).collect();
        assert_eq!(kinds, vec!["path".to_string()]);
        // The folder /music moves: both follow, below the new folder.
        let moved = lib.rename_track_path(Path::new("/music"), Path::new("/other")).unwrap();
        assert_eq!(moved.len(), 2);
        assert_eq!(lib.track(a).unwrap().path, PathBuf::from("/other/x.mp3"));
        assert_eq!(lib.track(b).unwrap().path, PathBuf::from("/other/b.mp3"));
        // A name that only shares a prefix is not inside the folder.
        let none = lib.rename_track_path(Path::new("/oth"), Path::new("/z")).unwrap();
        assert!(none.is_empty());
        // A target already in the library is not overwritten.
        let none = lib.rename_track_path(Path::new("/other/x.mp3"), Path::new("/other/b.mp3")).unwrap();
        assert!(none.is_empty());
    }

    /// [62] Key and grid confidence are kept with the analysis; a key you
    /// set yourself (the one-button fix) counts as sure.
    #[test]
    fn confidence_is_stored_and_a_set_key_is_sure() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "Unsure", Some(120.0), None);
        let am = MusicalKey::parse("Am").unwrap();
        let c = MusicalKey::parse("C").unwrap();
        let analysed = TrackAnalysis {
            key: Some(am),
            beatgrid: od_core::Beatgrid::constant(120.0, 0.0, 1, 60.0),
            confidence: Some(od_core::AnalysisConfidence {
                key: 0.3,
                key_alt: Some(c),
                grid: 0.4,
                bpm_alt: Some(60.0),
            }),
            ..Default::default()
        };
        lib.store_analysis(a, &analysed, DataSource::Analysis).unwrap();
        let back = lib.analysis(a).unwrap().confidence.unwrap();
        assert_eq!((back.key, back.key_alt, back.grid, back.bpm_alt), (0.3, Some(c), 0.4, Some(60.0)));
        lib.set_key(a, Some(c)).unwrap();
        let back = lib.analysis(a).unwrap();
        assert_eq!(back.key, Some(c));
        let conf = back.confidence.unwrap();
        assert_eq!((conf.key, conf.key_alt), (1.0, None), "your key is sure");
        assert_eq!(conf.grid, 0.4, "the grid stays a guess");
        // An analysis without confidence (older, or imported) has none.
        let b = track(&mut lib, "Older", Some(120.0), None);
        lib.store_analysis(b, &TrackAnalysis::default(), DataSource::Analysis).unwrap();
        assert_eq!(lib.analysis(b).unwrap().confidence, None);
    }

    #[test]
    fn phrase_edits_are_normalized_journaled_and_undoable() {
        use od_core::PhraseKind::*;
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "Phrased", Some(120.0), None);
        let p = |s: u32, e: u32, kind| Phrase::new(s * 4, e * 4, kind);
        let analysed = TrackAnalysis {
            phrases: vec![p(0, 16, Intro), p(16, 48, Chorus)],
            ..Default::default()
        };
        lib.store_analysis(a, &analysed, DataSource::Analysis)
            .unwrap();
        // A two-bar fragment joins its neighbour; same-kind neighbours merge.
        lib.set_phrases(
            a,
            &[
                p(0, 16, Intro),
                p(16, 18, Verse),
                p(18, 32, Chorus),
                p(32, 48, Chorus),
            ],
        )
        .unwrap();
        assert_eq!(
            lib.analysis(a).unwrap().phrases,
            vec![p(0, 18, Intro), p(18, 48, Chorus)]
        );
        let kind: String = lib
            .conn()
            .query_row(
                "SELECT kind FROM change ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            kind, "phrases",
            "the edit is in the change log (sticks resync the track)"
        );
        assert_eq!(lib.undo().unwrap().as_deref(), Some("Edit phrases"));
        assert_eq!(
            lib.analysis(a).unwrap().phrases,
            vec![p(0, 16, Intro), p(16, 48, Chorus)]
        );
        lib.redo().unwrap();
        assert_eq!(lib.analysis(a).unwrap().phrases.len(), 2);
        lib.set_phrases(a, &[]).unwrap();
        assert!(lib.analysis(a).unwrap().phrases.is_empty(), "cleared");
        // A track without an analysis row gets one.
        let b = track(&mut lib, "Fresh", None, None);
        lib.set_phrases(b, &[p(0, 32, Up)]).unwrap();
        assert_eq!(lib.analysis(b).unwrap().phrases, vec![p(0, 32, Up)]);
    }

    #[test]
    fn add_get_search() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "Deep Night", Some(124.0), Some("8A"));
        let b = track(&mut lib, "Sunrise Café", None, None);
        assert_eq!(lib.track_count().unwrap(), 2);
        assert_eq!(lib.track(a).unwrap().key, MusicalKey::parse("8A"));
        assert_eq!(lib.search("deep ni", 10).unwrap()[0].id, a);
        assert_eq!(lib.search("cafe", 10).unwrap()[0].id, b);
        assert!(lib.search("nothing", 10).unwrap().is_empty());
        // Adding the same path again returns the same id.
        let again = lib
            .add_track(&NewTrack {
                path: "/music/Deep Night.mp3".into(),
                content_hash: ContentHash("x".into()),
                file_size: 1,
                format: None,
                duration: 0.0,
                sample_rate: 0,
                channels: 2,
                bit_rate: None,
                bits_per_sample: None,
                tags: TrackTags::default(),
                artwork: None,
            })
            .unwrap();
        assert_eq!(again, a);
    }

    #[test]
    fn tag_edit_updates_search_index() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "Old", None, None);
        let mut tags = lib.track(a).unwrap().tags;
        tags.title = "Brand New".into();
        lib.set_tags(a, tags).unwrap();
        assert!(lib.search("old", 10).unwrap().is_empty());
        assert_eq!(lib.search("brand", 10).unwrap().len(), 1);
    }

    #[test]
    fn analysis_respects_priority() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "T", None, None);
        let mut an = TrackAnalysis {
            analysis_version: 1,
            beatgrid: Beatgrid::constant(128.0, 0.0, 1, 10.0),
            key: MusicalKey::parse("5A"),
            ..Default::default()
        };
        lib.store_analysis(a, &an, DataSource::Imported).unwrap();
        assert_eq!(lib.track(a).unwrap().bpm, Some(128.0));
        // Analysis must not override imported data.
        an.beatgrid = Beatgrid::constant(64.0, 0.0, 1, 10.0);
        an.key = MusicalKey::parse("1B");
        lib.store_analysis(a, &an, DataSource::Analysis).unwrap();
        assert_eq!(lib.track(a).unwrap().bpm, Some(128.0));
        assert_eq!(lib.track(a).unwrap().key, MusicalKey::parse("5A"));
        // Manual edits win.
        lib.set_beatgrid(a, Beatgrid::constant(126.0, 0.0, 1, 10.0))
            .unwrap();
        assert_eq!(
            lib.beatgrid_with_source(a).unwrap().unwrap().1,
            DataSource::Manual
        );
        assert_eq!(lib.track(a).unwrap().bpm, Some(126.0));
        assert_eq!(lib.analysis(a).unwrap().analysis_version, 1);
        assert!(lib.tracks_needing_analysis(2).unwrap().contains(&a));
    }

    #[test]
    fn imported_cues_keep_manual_hot_cues() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "T", None, None);
        lib.set_cues(a, vec![Cue::hot(0, 1.0)]).unwrap();
        lib.store_imported_cues(a, &[Cue::hot(0, 5.0), Cue::hot(1, 9.0), Cue::memory(2.0)])
            .unwrap();
        let cues = lib.cues(a).unwrap();
        assert_eq!(cues.len(), 3);
        assert!(
            cues.iter()
                .any(|c| c.kind == CueKind::Hot(0) && c.start == 1.0)
        );
        assert!(
            cues.iter()
                .any(|c| c.kind == CueKind::Hot(1) && c.source == DataSource::Imported)
        );
    }

    #[test]
    fn drop_marker_and_cue_trigger_round_trip() {
        let mut lib = Library::open_in_memory().unwrap();
        let t = track(&mut lib, "Drop", Some(120.0), None);
        let mut c = Cue::hot(0, 4.0);
        c.trigger = od_core::CueTrigger::Gate;
        lib.set_cues(t, vec![c]).unwrap();
        assert_eq!(lib.cues(t).unwrap()[0].trigger, od_core::CueTrigger::Gate);
        assert_eq!(lib.drop_marker(t).unwrap(), None);
        lib.set_drop_marker(t, Some(32.0)).unwrap();
        assert_eq!(lib.drop_marker(t).unwrap(), Some(32.0));
        lib.undo().unwrap();
        assert_eq!(lib.drop_marker(t).unwrap(), None, "undo clears the mark");
    }

    /// [76] Only marked tracks are created ones; the mark survives tag
    /// edits and goes with the track.
    #[test]
    fn created_tracks_are_the_marked_ones() {
        let mut lib = Library::open_in_memory().unwrap();
        let a = track(&mut lib, "Made", Some(120.0), None);
        let b = track(&mut lib, "Bought", Some(120.0), None);
        assert!(lib.created_tracks().unwrap().is_empty());
        lib.mark_created(a).unwrap();
        lib.mark_created(a).unwrap();
        let mut tags = lib.track(a).unwrap().tags;
        tags.comment = "changed by hand".into();
        lib.set_tags(a, tags).unwrap();
        let ids: Vec<TrackId> = lib.created_tracks().unwrap().iter().map(|t| t.id).collect();
        assert_eq!(ids, [a]);
        assert_ne!(ids, [b]);
        lib.remove_track(a).unwrap();
        assert!(lib.created_tracks().unwrap().is_empty(), "gone with the track");
    }

    /// [81] Analysis gives a CREATE track no key: it keeps the one CREATE
    /// set, or none (a drum loop); other tracks take the analysed key.
    #[test]
    fn analysis_leaves_the_key_of_a_created_track_alone() {
        let mut lib = Library::open_in_memory().unwrap();
        let made = track(&mut lib, "Loop", Some(120.0), None);
        let bought = track(&mut lib, "Bought", Some(120.0), None);
        lib.mark_created(made).unwrap();
        let am = MusicalKey::parse("Am").unwrap();
        let analysed = TrackAnalysis { key: Some(am), ..Default::default() };
        lib.store_analysis(made, &analysed, DataSource::Analysis).unwrap();
        lib.store_analysis(bought, &analysed, DataSource::Analysis).unwrap();
        assert_eq!(lib.key_with_source(made).unwrap(), None, "left empty");
        assert_eq!(lib.key_with_source(bought).unwrap(), Some((am, DataSource::Analysis)));
    }
}
