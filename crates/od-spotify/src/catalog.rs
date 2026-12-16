//! What the Web API answers, read into the few fields the page shows.
//!
//! The answers are read as plain JSON rather than typed structs: Spotify
//! renamed fields in 2026 (a playlist's `tracks` became `items`, an entry's
//! `track` became `item`), and both spellings are read so a list works
//! whichever one arrives.

use serde_json::Value;

/// One page of a paged answer: what it held, how many entries it had (some
/// are skipped: episodes, removed tracks) and whether another page follows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub seen: usize,
    pub more: bool,
}

/// One of his playlists (owned, collaborative or followed).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub total: u32,
}

/// A saved album.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Album {
    pub id: String,
    pub name: String,
    /// Its artists, joined.
    pub artists: String,
    pub year: String,
    pub total: u32,
}

impl Album {
    /// "Artist – Album", the way the tree lists it.
    pub fn label(&self) -> String {
        if self.artists.is_empty() {
            self.name.clone()
        } else {
            format!("{} – {}", self.artists, self.name)
        }
    }
}

/// A track of a list. A local file of his Spotify has no id but keeps its
/// name and artist, which is all a Soulseek search needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u64,
}

/// Words that make the tail of a title a mix, not part of the title.
const MIX_WORDS: [&str; 10] = [
    "mix",
    "remix",
    "edit",
    "dub",
    "version",
    "rework",
    "vip",
    "remaster",
    "instrumental",
    "bootleg",
];

impl Track {
    pub fn artists_line(&self) -> String {
        self.artists.join(", ")
    }

    /// "m:ss".
    pub fn length(&self) -> String {
        if self.duration_ms == 0 {
            return String::new();
        }
        let secs = self.duration_ms / 1000;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    /// What to look for in Soulseek, written like a Beatport track's:
    /// "artist - title (mix)", without the "Original Mix" no file is called by
    /// and without a "Remastered 2011".
    pub fn search_text(&self) -> String {
        let (title, mix) = split_mix(&self.name);
        let low = mix.to_lowercase();
        let keep = !mix.is_empty() && low != "original mix" && !low.contains("remaster");
        let artists = self.artists_line();
        let mut out = if artists.is_empty() {
            title
        } else {
            format!("{artists} - {title}")
        };
        if keep {
            out.push_str(&format!(" ({mix})"));
        }
        out.trim().to_string()
    }
}

/// "Title - Extended Mix" or "Title (Extended Mix)" → ("Title", "Extended
/// Mix"); a title without a mix comes back whole.
pub fn split_mix(name: &str) -> (String, String) {
    let name = name.trim();
    let is_mix = |tail: &str| {
        let low = tail.to_lowercase();
        MIX_WORDS.iter().any(|w| low.contains(w))
    };
    if let Some((title, tail)) = name.rsplit_once(" - ") {
        if is_mix(tail) && !title.trim().is_empty() {
            return (title.trim().to_string(), tail.trim().to_string());
        }
    }
    if name.ends_with(')') {
        if let Some(open) = name.rfind('(') {
            let inner = &name[open + 1..name.len() - 1];
            let title = name[..open].trim();
            if is_mix(inner) && !title.is_empty() {
                return (title.to_string(), inner.trim().to_string());
            }
        }
    }
    (name.to_string(), String::new())
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn entries(v: &Value) -> &[Value] {
    v.get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn more(v: &Value) -> bool {
    v.get("next")
        .and_then(Value::as_str)
        .is_some_and(|n| !n.is_empty())
}

fn artist_names(v: &Value) -> Vec<String> {
    v.get("artists")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|x| text(x, "name"))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /me/playlists`.
pub fn parse_playlists(v: &Value) -> Page<Playlist> {
    let raw = entries(v);
    let items = raw
        .iter()
        .filter(|p| p.is_object())
        .map(|p| Playlist {
            id: text(p, "id"),
            name: text(p, "name"),
            owner: p
                .get("owner")
                .map(|o| {
                    let shown = text(o, "display_name");
                    if shown.is_empty() { text(o, "id") } else { shown }
                })
                .unwrap_or_default(),
            // `items.total` since 2026, `tracks.total` before.
            total: ["items", "tracks"]
                .iter()
                .find_map(|k| p.get(*k)?.get("total")?.as_u64())
                .unwrap_or(0) as u32,
        })
        .filter(|p| !p.id.is_empty())
        .collect();
    Page {
        items,
        seen: raw.len(),
        more: more(v),
    }
}

fn album_of(a: &Value) -> Album {
    Album {
        id: text(a, "id"),
        name: text(a, "name"),
        artists: artist_names(a).join(", "),
        year: text(a, "release_date").chars().take(4).collect(),
        total: a.get("total_tracks").and_then(Value::as_u64).unwrap_or(0) as u32,
    }
}

/// `GET /me/albums`: each entry wraps its album.
pub fn parse_albums(v: &Value) -> Page<Album> {
    let raw = entries(v);
    let items = raw
        .iter()
        .map(|e| album_of(e.get("album").filter(|a| a.is_object()).unwrap_or(e)))
        .filter(|a| !a.id.is_empty())
        .collect();
    Page {
        items,
        seen: raw.len(),
        more: more(v),
    }
}

/// The tracks of Liked Songs (`/me/tracks`, entries wrap a `track`), of a
/// playlist (`/playlists/{id}/items`, entries wrap an `item` or, before 2026,
/// a `track`) or of an album (`/albums/{id}/tracks`, entries are the tracks
/// and carry no album: `album` names it).
pub fn parse_tracks(v: &Value, album: &str) -> Page<Track> {
    let raw = entries(v);
    let items = raw
        .iter()
        .filter_map(|e| {
            let t = ["item", "track"]
                .iter()
                .find_map(|k| e.get(*k).filter(|x| x.is_object()))
                .unwrap_or(e);
            // Episodes and anything else that is not music stay out.
            let kind = text(t, "type");
            if !kind.is_empty() && kind != "track" {
                return None;
            }
            let name = text(t, "name");
            if name.is_empty() {
                return None;
            }
            let own_album = t.get("album").map(|a| text(a, "name")).unwrap_or_default();
            Some(Track {
                id: text(t, "id"),
                name,
                artists: artist_names(t),
                album: if own_album.is_empty() { album.trim().to_string() } else { own_album },
                duration_ms: t.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect();
    Page {
        items,
        seen: raw.len(),
        more: more(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn playlists_with_both_spellings_of_the_count() {
        let page = parse_playlists(&json(
            r#"{"items":[
                {"id":"p1","name":" Warm up ","owner":{"id":"gsus","display_name":"Jesús"},"items":{"total":12}},
                {"id":"p2","name":"Peak","owner":{"id":"someone"},"tracks":{"total":40}},
                null,
                {"id":"","name":"no id"}
            ],"next":"https://api.spotify.com/v1/me/playlists?offset=50"}"#,
        ));
        assert_eq!(page.seen, 4);
        assert!(page.more);
        assert_eq!(
            page.items,
            vec![
                Playlist { id: "p1".into(), name: "Warm up".into(), owner: "Jesús".into(), total: 12 },
                Playlist { id: "p2".into(), name: "Peak".into(), owner: "someone".into(), total: 40 },
            ]
        );
    }

    #[test]
    fn saved_albums() {
        let page = parse_albums(&json(
            r#"{"items":[{"added_at":"2026-01-01T00:00:00Z","album":{
                "id":"a1","name":"Unexpected","release_date":"1997-03-10","total_tracks":11,
                "artists":[{"name":"Laurent Garnier"}]}}],"next":null}"#,
        ));
        assert!(!page.more);
        assert_eq!(page.items.len(), 1);
        let a = &page.items[0];
        assert_eq!((a.id.as_str(), a.year.as_str(), a.total), ("a1", "1997", 11));
        assert_eq!(a.label(), "Laurent Garnier – Unexpected");
    }

    #[test]
    fn tracks_from_liked_playlists_and_albums() {
        // Liked Songs: entries wrap a "track".
        let liked = parse_tracks(
            &json(
                r#"{"items":[{"track":{"id":"t1","type":"track","name":"The Man With The Red Face",
                "artists":[{"name":"Laurent Garnier"}],"album":{"name":"Unreasonable Behaviour"},
                "duration_ms":605000}}],"next":null}"#,
            ),
            "",
        );
        assert_eq!(liked.items[0].album, "Unreasonable Behaviour");
        assert_eq!(liked.items[0].length(), "10:05");
        // A playlist since 2026: "item"; an episode and a removed track are
        // skipped, a local file (no id) stays.
        let list = parse_tracks(
            &json(
                r#"{"items":[
                    {"item":{"id":"t2","type":"track","name":"Strings of Life","artists":[{"name":"Rhythim Is Rhythim"}],"duration_ms":1000}},
                    {"item":{"id":"e1","type":"episode","name":"A podcast"}},
                    {"item":null,"track":null},
                    {"track":{"id":null,"type":"track","name":"White label","artists":[{"name":"Unknown"}],"is_local":true}}
                ],"next":null}"#,
            ),
            "",
        );
        assert_eq!(list.seen, 4);
        let names: Vec<&str> = list.items.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Strings of Life", "White label"]);
        // An album's tracks carry no album: the caller names it.
        let album = parse_tracks(
            &json(r#"{"items":[{"id":"t3","type":"track","name":"Crispy Bacon","artists":[{"name":"Laurent Garnier"}],"duration_ms":400000}],"next":null}"#),
            "Unexpected",
        );
        assert_eq!(album.items[0].album, "Unexpected");
    }

    fn track(artists: &[&str], name: &str) -> Track {
        Track {
            name: name.into(),
            artists: artists.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_handoff_search_is_artist_title_and_mix() {
        assert_eq!(
            track(&["Laurent Garnier"], "The Man With The Red Face").search_text(),
            "Laurent Garnier - The Man With The Red Face"
        );
        assert_eq!(
            track(&["Bicep", "Clara La San"], "Apricots - Extended Mix").search_text(),
            "Bicep, Clara La San - Apricots (Extended Mix)"
        );
        assert_eq!(
            track(&["Moby"], "Go (Woodtick Mix)").search_text(),
            "Moby - Go (Woodtick Mix)"
        );
        // Nobody names a file "Original Mix" or "Remastered".
        assert_eq!(track(&["DJ"], "Tune - Original Mix").search_text(), "DJ - Tune");
        assert_eq!(track(&["Band"], "Song - Remastered 2011").search_text(), "Band - Song");
        // A dash that is part of the title stays.
        assert_eq!(track(&["A"], "Left - Right").search_text(), "A - Left - Right");
        assert_eq!(track(&[], "Lonely title").search_text(), "Lonely title");
    }
}
