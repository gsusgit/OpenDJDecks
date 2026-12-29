//! The catalogue: what Beatport sells, read with a bearer token.
//!
//! Every call here needs an access token from [`crate::Client::login`] (or a
//! renewal). The shapes are the API's own as it answers on 2026-12-10, written
//! down because three of them are not what the documentation suggests: search
//! comes back under `tracks`, not `results`; a genre's top is a list of tracks
//! with no paging (n ≤ 100); and tokens last ten hours and rotate.

use crate::Error;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde::Deserializer;

/// A field the API may send as `null` (seen on charts, 2026-12-15, `TECH-05`):
/// read it as its default instead of failing the whole page.
fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// One name with its slug (labels, genres, sub-genres).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Named {
    /// Present on sub-genres and labels; the `{name, slug}` references inside a
    /// track leave it out, hence the default.
    #[serde(default, deserialize_with = "nullable")]
    pub id: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub slug: String,
}

/// An artist or a remixer: only the name is used on screen.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Artist {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: String,
}

/// The release a track came out on, with its label.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Release {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub label: Option<Named>,
}

/// The key, in the notation a DJ reads: Camelot when the API gives it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Key {
    #[serde(default)]
    pub camelot_number: Option<u32>,
    #[serde(default)]
    pub camelot_letter: String,
    #[serde(default)]
    pub name: String,
}

impl Key {
    /// `9B`, or the musical name when the API sent no Camelot.
    pub fn camelot(&self) -> String {
        match (self.camelot_number, self.camelot_letter.trim()) {
            (Some(n), letter) if !letter.is_empty() => format!("{n}{letter}"),
            _ => self.name.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Price {
    #[serde(default)]
    pub display: String,
}

/// A track: what a DJ buys.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Track {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mix_name: String,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub remixers: Vec<Artist>,
    #[serde(default)]
    pub release: Option<Release>,
    #[serde(default)]
    pub genre: Option<Named>,
    #[serde(default)]
    pub key: Option<Key>,
    #[serde(default)]
    pub bpm: Option<u32>,
    #[serde(default)]
    pub length_ms: Option<u64>,
    #[serde(default)]
    pub price: Option<Price>,
    #[serde(default)]
    pub new_release_date: String,
    #[serde(default)]
    pub is_hype: bool,
    #[serde(default)]
    pub slug: String,
}

impl Track {
    /// `Bicep & Joy Orbison`.
    pub fn artists_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.trim())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(" & ")
    }

    /// The mix, when it is not the plain original.
    pub fn mix(&self) -> String {
        let mix = self.mix_name.trim();
        if mix.is_empty() || mix.eq_ignore_ascii_case("original mix") {
            String::new()
        } else {
            mix.to_string()
        }
    }

    /// `Name (Extended Mix)` — the title as a shop shows it.
    pub fn title(&self) -> String {
        let mix = self.mix();
        if mix.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, mix)
        }
    }

    pub fn label(&self) -> String {
        self.release
            .as_ref()
            .and_then(|r| r.label.as_ref())
            .map(|l| l.name.clone())
            .unwrap_or_default()
    }

    pub fn key_line(&self) -> String {
        self.key.as_ref().map(Key::camelot).unwrap_or_default()
    }

    /// `5:34`, from the length in milliseconds.
    pub fn length(&self) -> String {
        let Some(ms) = self.length_ms else {
            return String::new();
        };
        let secs = ms / 1000;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    pub fn year(&self) -> String {
        self.new_release_date
            .get(..4)
            .unwrap_or_default()
            .to_string()
    }

    /// The shop's page for this track (the `url` in the API's answer is its
    /// own endpoint, not the page a person visits).
    pub fn page(&self) -> String {
        format!("https://www.beatport.com/track/{}/{}", self.slug, self.id)
    }

    /// What to look for in Soulseek: who and what, with the mix but without
    /// the "Original Mix" that no file is called by.
    pub fn search_text(&self) -> String {
        let mix = self.mix();
        let mut out = format!("{} - {}", self.artists_line(), self.name);
        if !mix.is_empty() {
            out.push_str(&format!(" ({mix})"));
        }
        out.trim().to_string()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Person {
    #[serde(default, deserialize_with = "nullable")]
    pub owner_name: String,
}

/// A chart: Beatport's own or a DJ's.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Chart {
    #[serde(default, deserialize_with = "nullable")]
    pub id: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub track_count: u32,
    #[serde(default, deserialize_with = "nullable")]
    pub publish_date: String,
    #[serde(default, deserialize_with = "nullable")]
    pub slug: String,
    #[serde(default)]
    pub person: Option<Person>,
    #[serde(default, deserialize_with = "nullable")]
    pub genres: Vec<Named>,
}

impl Chart {
    pub fn author(&self) -> String {
        self.person
            .as_ref()
            .map(|p| p.owner_name.clone())
            .unwrap_or_default()
    }

    pub fn year(&self) -> String {
        self.publish_date.get(..4).unwrap_or_default().to_string()
    }

    /// `2026-12-10`, from `publish_date`. Empty when the API sent no date.
    pub fn date(&self) -> String {
        if self.publish_date.len() >= 10 {
            self.publish_date[..10].to_string()
        } else {
            self.publish_date.clone()
        }
    }

    pub fn page(&self) -> String {
        format!("https://www.beatport.com/chart/{}/{}", self.slug, self.id)
    }
}

/// A genre, with the family it belongs to.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Genre {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub category: Option<Named>,
    #[serde(default)]
    pub sub_genres: Vec<Named>,
}

impl Genre {
    /// `Electronic`, or empty when the API sent no family.
    pub fn family(&self) -> String {
        self.category
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }
}

/// How a genre's tracks are chosen: its top hundred, the newest, or what
/// Beatport is pushing (`is_hype`). A fourth lens lists its releases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// The genre's most played hundred: the one `/top/{n}/` allows.
    #[default]
    Top,
    Newest,
    Hype,
}

/// A tempo range, as a release states it (`{min, max}`).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Range {
    #[serde(default)]
    pub min: i32,
    #[serde(default)]
    pub max: i32,
}

/// A record: a release as the shop lists it, whose tracks come from
/// `/catalog/releases/{id}/tracks/`. (The `Release` a `Track` carries is only
/// the reference: name, slug and label.)
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Record {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub publish_date: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub bpm_range: Option<Range>,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub label: Option<Named>,
}

impl Record {
    /// The artists, on one line, the way the shop writes them.
    pub fn artists_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(" & ")
    }

    pub fn label_name(&self) -> String {
        self.label.as_ref().map(|l| l.name.clone()).unwrap_or_default()
    }

    /// `124–132`, `124` when the whole record is one tempo, else empty.
    pub fn bpm_line(&self) -> String {
        match self.bpm_range {
            Some(r) if r.min != r.max => format!("{}–{}", r.min, r.max),
            Some(r) if r.min > 0 => r.min.to_string(),
            _ => String::new(),
        }
    }

    pub fn year(&self) -> String {
        self.publish_date.get(..4).unwrap_or_default().to_string()
    }

    pub fn page(&self) -> String {
        format!("https://www.beatport.com/release/{}/{}/", self.slug, self.id)
    }
}

/// One of the DJ's own lists: his playlists, with what they hold.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Playlist {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub track_count: u32,
    /// `[min, max]`, or empty when the API sent none.
    #[serde(default)]
    pub bpm_range: Vec<i32>,
    /// Just the names: `/my/playlists/` sends `["Tech House", …]`, not the
    /// genre objects the catalogue uses. (Read on 2026-12-12, after the first
    /// attempt raised `invalid type: string "Tech House", expected struct
    /// Named` — the whole lens failed on it.)
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub is_public: bool,
    #[serde(default)]
    pub created_date: String,
}

impl Playlist {
    /// The genres it covers, on one line.
    pub fn genres_line(&self) -> String {
        self.genres.join(", ")
    }

    /// `124–132` when it covers a range, `124` when it is one tempo, else empty.
    pub fn bpm_line(&self) -> String {
        match self.bpm_range.as_slice() {
            [a, b] if a != b => format!("{a}–{b}"),
            [a, ..] => a.to_string(),
            _ => String::new(),
        }
    }

    pub fn year(&self) -> String {
        self.created_date.get(..4).unwrap_or_default().to_string()
    }
}

impl crate::Client {
    /// The DJ's own lists, read with his session: 69 on 2026-12-12, some
    /// public and some not. Beatport's editorial ones are not reachable as a
    /// catalogue (their directory answers 504), only by id.
    pub fn my_playlists(&self, access: &str) -> Result<Vec<Playlist>, Error> {
        self.list("/my/playlists/?per_page=100", access, "results")
    }

    /// The tracks of one of his lists, in the order he put them. The answer is
    /// a list of positions, each with the track inside it.
    pub fn playlist_tracks(
        &self,
        access: &str,
        playlist: i64,
        per_page: u32,
    ) -> Result<Vec<Track>, Error> {
        #[derive(Deserialize)]
        struct Held {
            #[serde(default)]
            track: Option<Track>,
        }
        let held: Vec<Held> = self.list(
            &format!(
                "/catalog/playlists/{playlist}/tracks/?per_page={}",
                clamp(per_page)
            ),
            access,
            "results",
        )?;
        Ok(held.into_iter().filter_map(|h| h.track).collect())
    }

    /// Beatport's charts, newest first. `chart_tracks` opens one.
    pub fn charts(&self, access: &str, page: u32, per_page: u32) -> Result<Vec<Chart>, Error> {
        self.list(
            &format!("/catalog/charts/?page={page}&per_page={}", clamp(per_page)),
            access,
            "results",
        )
    }

    /// The tracks of one chart.
    pub fn chart_tracks(
        &self,
        access: &str,
        chart: i64,
        per_page: u32,
    ) -> Result<Vec<Track>, Error> {
        self.list(
            &format!(
                "/catalog/charts/{chart}/tracks/?per_page={}",
                clamp(per_page)
            ),
            access,
            "results",
        )
    }

    /// Beatport's global top tracks, by popularity. The endpoint takes the
    /// count in the path (1 to 100), and the page size caps what comes back.
    pub fn top_tracks(&self, access: &str, per_page: u32) -> Result<Vec<Track>, Error> {
        let per_page = clamp(per_page);
        self.list(
            &format!("/catalog/tracks/top/100/?per_page={per_page}"),
            access,
            "results",
        )
    }

    /// Every genre the shop has (47 on 2026-12-10).
    pub fn genres(&self, access: &str) -> Result<Vec<Genre>, Error> {
        self.list("/catalog/genres/?per_page=100", access, "results")
    }

    /// The tracks of a genre, by the lens he picked. `sub` narrows it to one of
    /// the genre's sub-genres (only the two lists accept it; the top has no
    /// sub-genre of its own and ignores it).
    pub fn genre_tracks(
        &self,
        access: &str,
        genre: i64,
        sub: Option<i64>,
        order: Order,
        per_page: u32,
    ) -> Result<Vec<Track>, Error> {
        let per_page = clamp(per_page);
        let path = match order {
            Order::Top => format!("/catalog/genres/{genre}/top/100/?per_page={per_page}"),
            Order::Newest | Order::Hype => {
                let key = match sub {
                    Some(s) => format!("sub_genre_id={s}"),
                    None => format!("genre_id={genre}"),
                };
                let what = if order == Order::Hype {
                    "is_hype=true"
                } else {
                    "order_by=-publish_date"
                };
                format!("/catalog/tracks/?{key}&{what}&per_page={per_page}")
            }
        };
        self.list(&path, access, "results")
    }

    /// A genre's newest releases, as the shop lists them.
    pub fn genre_releases(
        &self,
        access: &str,
        genre: i64,
        sub: Option<i64>,
        per_page: u32,
    ) -> Result<Vec<Record>, Error> {
        let key = match sub {
            Some(s) => format!("sub_genre_id={s}"),
            None => format!("genre_id={genre}"),
        };
        self.list(
            &format!(
                "/catalog/releases/?{key}&order_by=-publish_date&per_page={}",
                clamp(per_page)
            ),
            access,
            "results",
        )
    }

    /// The tracks of one release.
    pub fn release_tracks(
        &self,
        access: &str,
        release: i64,
        per_page: u32,
    ) -> Result<Vec<Track>, Error> {
        self.list(
            &format!("/catalog/releases/{release}/tracks/?per_page={}", clamp(per_page)),
            access,
            "results",
        )
    }

    /// Free-text search over the catalogue. Only tracks: that is what a DJ
    /// looks for here, and the endpoint needs `type` to filter at all.
    pub fn search(&self, access: &str, query: &str, per_page: u32) -> Result<Vec<Track>, Error> {
        let q = crate::form_encode(query.trim());
        self.list(
            &format!(
                "/catalog/search/?q={q}&type=tracks&per_page={}",
                clamp(per_page)
            ),
            access,
            // Search answers under `tracks`, not `results`: its own shape.
            "tracks",
        )
    }

    /// Free-text search of charts. The answer comes under `charts`, the same
    /// shape as `/catalog/charts/`, so a hit opens like any other chart.
    pub fn search_charts(
        &self,
        access: &str,
        query: &str,
        per_page: u32,
    ) -> Result<Vec<Chart>, Error> {
        let q = crate::form_encode(query.trim());
        self.list(
            &format!(
                "/catalog/search/?q={q}&type=charts&per_page={}",
                clamp(per_page)
            ),
            access,
            "charts",
        )
    }

    /// One authenticated GET, and the list inside the answer.
    fn list<T: DeserializeOwned>(
        &self,
        path: &str,
        access: &str,
        key: &str,
    ) -> Result<Vec<T>, Error> {
        let json = self.bearer(path, access)?;
        let list = json
            .get(key)
            .cloned()
            .ok_or_else(|| Error::Shape(format!("no `{key}` in the answer to {path}")))?;
        serde_json::from_value(list).map_err(|e| Error::Shape(format!("{path}: {e}")))
    }

    /// One authenticated GET, as JSON.
    fn bearer(&self, path: &str, access: &str) -> Result<serde_json::Value, Error> {
        let resp = self
            .agent
            .get(&format!("{}{path}", self.base))
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {access}"))
            .call()
            .map_err(crate::network)?;
        let status = resp.status().as_u16();
        if status == 401 {
            return Err(Error::Unauthorized);
        }
        if !(200..300).contains(&status) {
            return Err(crate::failure(resp));
        }
        crate::json_of(resp)
    }
}

/// What the API accepts as a page size.
fn clamp(per_page: u32) -> u32 {
    per_page.clamp(1, 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GENRE_TOP: &str = r#"{"count":100,"page":1,"per_page":5,"results":[
      {"id":31401427,"name":"Innerbass","mix_name":"Original Mix","bpm":138,"length_ms":334347,
       "new_release_date":"2026-12-04","slug":"innerbass","is_hype":false,
       "artists":[{"id":15479,"name":"Adam Beyer","slug":"adam-beyer"}],
       "remixers":[],
       "release":{"id":7740661,"name":"Innerbass","slug":"innerbass","label":{"id":2027,"name":"Drumcode","slug":"drumcode"}},
       "genre":{"id":6,"name":"Techno (Peak Time / Driving)","slug":"techno-peak-time-driving"},
       "key":{"camelot_number":9,"camelot_letter":"B","name":"G Major"},
       "price":{"display":"€2.39"}},
      {"id":1,"name":"Both Sides","mix_name":"Extended Mix","bpm":132,"length_ms":420000,
       "new_release_date":"2025-03-01","slug":"both-sides",
       "artists":[{"name":"Bicep"},{"name":"Joy Orbison"}],
       "remixers":[{"name":"Peach"}],
       "release":{"name":"Both Sides","slug":"both-sides","label":{"name":"Ninja Tune","slug":"ninja-tune"}}}
    ]}"#;

    #[test]
    fn a_track_reads_like_a_shop_line() {
        let v: serde_json::Value = serde_json::from_str(GENRE_TOP).unwrap();
        let tracks: Vec<Track> = serde_json::from_value(v["results"].clone()).unwrap();
        let a = &tracks[0];
        assert_eq!(a.artists_line(), "Adam Beyer");
        assert_eq!(a.title(), "Innerbass", "an original mix does not say so");
        assert_eq!(a.label(), "Drumcode");
        assert_eq!(a.key_line(), "9B");
        assert_eq!(a.bpm, Some(138));
        assert_eq!(a.length(), "5:34");
        assert_eq!(a.year(), "2026");
        assert_eq!(
            a.page(),
            "https://www.beatport.com/track/innerbass/31401427"
        );
        assert_eq!(a.search_text(), "Adam Beyer - Innerbass");

        let b = &tracks[1];
        assert_eq!(b.artists_line(), "Bicep & Joy Orbison");
        assert_eq!(b.title(), "Both Sides (Extended Mix)");
        assert_eq!(
            b.search_text(),
            "Bicep & Joy Orbison - Both Sides (Extended Mix)"
        );
        assert_eq!(b.key_line(), "", "no key in the answer, nothing shown");
        assert_eq!(b.length(), "7:00");
    }

    #[test]
    fn a_chart_says_who_made_it() {
        let json = r#"{"count":10000,"page":1,"per_page":3,"results":[
          {"id":911698,"name":"Groovy Vibes","track_count":10,"publish_date":"2026-12-10T13:03:07-07:00",
           "slug":"groovy-vibes","genres":[{"name":"House"}],
           "person":{"id":579157,"owner_name":"Catty Jay","owner_slug":"cattyjay"}}]}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let charts: Vec<Chart> = serde_json::from_value(v["results"].clone()).unwrap();
        assert_eq!(charts[0].author(), "Catty Jay");
        assert_eq!(charts[0].track_count, 10);
        assert_eq!(charts[0].year(), "2026");
        assert_eq!(charts[0].date(), "2026-12-10");
        assert_eq!(
            charts[0].page(),
            "https://www.beatport.com/chart/groovy-vibes/911698"
        );
    }

    #[test]
    fn a_chart_search_reads_the_charts_key() {
        // Live answer of `/catalog/search/?type=charts`, 2026-12-21: the list
        // is under `charts`, and an older chart can send `person: null`.
        let json = r#"{"count":138,"page":"1","per_page":2,"charts":[
          {"id":17336,"name":"DJ Chus","track_count":10,
           "publish_date":"2009-07-29T10:44:25-06:00","slug":"dj-chus",
           "person":null,
           "genres":[{"id":11,"name":"Tech House","slug":"tech-house"}]}]}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let charts: Vec<Chart> = serde_json::from_value(v["charts"].clone()).unwrap();
        assert_eq!(charts[0].name, "DJ Chus");
        assert_eq!(charts[0].author(), "");
        assert_eq!(charts[0].track_count, 10);
        assert_eq!(charts[0].year(), "2009");
        assert_eq!(charts[0].date(), "2009-07-29");
        assert_eq!(charts[0].genres[0].name, "Tech House");
        assert_eq!(
            charts[0].page(),
            "https://www.beatport.com/chart/dj-chus/17336"
        );
    }

    #[test]
    fn a_genre_keeps_its_family() {
        let json = r#"{"count":47,"results":[{"id":6,"name":"Techno (Peak Time / Driving)",
          "slug":"techno-peak-time-driving","category":{"id":1,"name":"Electronic"},
          "sub_genres":[{"name":"Hard Techno","slug":"hard-techno"}]}]}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let genres: Vec<Genre> = serde_json::from_value(v["results"].clone()).unwrap();
        assert_eq!(genres[0].family(), "Electronic");
        assert_eq!(genres[0].sub_genres.len(), 1);
    }

    #[test]
    fn a_key_without_camelot_falls_back_to_its_name() {
        let k = Key {
            camelot_number: None,
            camelot_letter: String::new(),
            name: "A minor".into(),
        };
        assert_eq!(k.camelot(), "A minor");
        let k = Key {
            camelot_number: Some(8),
            camelot_letter: "A".into(),
            name: "A minor".into(),
        };
        assert_eq!(k.camelot(), "8A");
    }

    #[test]
    fn one_of_his_lists_says_what_it_holds() {
        let json = r#"{"count":69,"results":[
          {"id":6776759,"name":"chorraditas","track_count":4,"bpm_range":[124,132],
           "genres":["House","Techno (Raw / Deep / Hypnotic)"],
           "is_public":false,"created_date":"2026-11-02T10:00:00-06:00"}]}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let lists: Vec<Playlist> = serde_json::from_value(v["results"].clone()).unwrap();
        let p = &lists[0];
        assert_eq!(p.name, "chorraditas");
        assert_eq!(p.track_count, 4);
        assert_eq!(p.genres_line(), "House, Techno (Raw / Deep / Hypnotic)");
        assert_eq!(p.bpm_line(), "124–132");
        assert_eq!(p.year(), "2026");
        assert!(!p.is_public, "a private list knows it is");
    }

    #[test]
    fn a_list_of_one_tempo_or_of_none_still_reads() {
        let one = Playlist {
            bpm_range: vec![128, 128],
            ..Default::default()
        };
        assert_eq!(one.bpm_line(), "128");
        let none = Playlist::default();
        assert_eq!(none.bpm_line(), "", "no range, no number");
        assert_eq!(none.genres_line(), "", "no genres, no line");
        assert_eq!(none.year(), "", "no date, no year");
    }

    #[test]
    fn a_record_reads_like_a_shop_line() {
        let json = r#"{"count":2294,"results":[
          {"id":7812539,"name":"Le 19e (Extended Mix)","track_count":1,
           "publish_date":"2026-12-09","slug":"le-19e",
           "bpm_range":{"min":135,"max":135},
           "artists":[{"name":"Edmonda"},{"name":"Kolter"}],
           "label":{"id":66449,"name":"DistroKid"}}]}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let records: Vec<Record> = serde_json::from_value(v["results"].clone()).unwrap();
        let r = &records[0];
        assert_eq!(r.artists_line(), "Edmonda & Kolter");
        assert_eq!(r.label_name(), "DistroKid");
        assert_eq!(r.bpm_line(), "135", "one tempo, one number");
        assert_eq!(r.year(), "2026");
        assert_eq!(r.track_count, 1);
        assert_eq!(
            r.page(),
            "https://www.beatport.com/release/le-19e/7812539/"
        );
        let spread = Record {
            bpm_range: Some(Range { min: 124, max: 130 }),
            ..Default::default()
        };
        assert_eq!(spread.bpm_line(), "124–130");
        assert_eq!(Record::default().bpm_line(), "", "no range, no number");
    }

    #[test]
    fn an_empty_answer_is_an_empty_list_not_a_crash() {
        let v: serde_json::Value = serde_json::from_str(r#"{"count":0,"results":[]}"#).unwrap();
        let tracks: Vec<Track> = serde_json::from_value(v["results"].clone()).unwrap();
        assert!(tracks.is_empty());
    }
}
