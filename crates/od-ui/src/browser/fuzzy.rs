//! Search over the browser's lists ([26]).
//!
//! Every word of the query has to be found somewhere in the track: in the
//! title, artist or album as a whole word, the start of a word, or a part of
//! a word (at least three letters). A word with a wrong letter does not
//! match. Genre, label, remixer and comment count when they hold the word as
//! it is typed. Each hit scores by how good it is and where it was found
//! (title before artist before album), so the best matches come first.

use od_library::TrackRecord;

/// How the query is held: lower-case words with accents folded.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Query {
    words: Vec<String>,
    whole: String,
}

impl Query {
    pub fn new(q: &str) -> Self {
        let whole = fold(q.trim());
        let words: Vec<String> = words(&whole).map(str::to_string).collect();
        Self { words, whole }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// Lower case, common accents and umlauts folded to their base letter.
pub(crate) fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
            'ñ' | 'ń' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
            'ý' | 'ÿ' => 'y',
            'ś' | 'š' | 'ß' => 's',
            'ž' | 'ź' | 'ż' => 'z',
            'ł' => 'l',
            c => c,
        })
        .collect()
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// A field folded once ([63]): its text and its words.
#[derive(Clone, Debug, Default)]
pub(crate) struct Field {
    text: String,
    words: Vec<String>,
}

impl Field {
    fn new(raw: &str) -> Self {
        let text = fold(raw);
        let words = words(&text).map(str::to_string).collect();
        Self { text, words }
    }
}

/// A track's searchable text, folded once and kept while only the search
/// changes ([63]).
#[derive(Clone, Debug, Default)]
pub(crate) struct Folded {
    title: Field,
    artist: Field,
    album: Field,
    rest: String,
}

impl Folded {
    pub fn of(t: &TrackRecord) -> Self {
        Self {
            title: Field::new(&t.tags.title),
            artist: Field::new(&t.tags.artist),
            album: Field::new(&t.tags.album),
            rest: fold(&format!(
                "{} {} {} {}",
                t.tags.genre, t.tags.label, t.tags.remixer, t.tags.comment
            )),
        }
    }
}

impl Folded {
    /// The same from loose fields (a file in the Explorer); `rest` is the
    /// text that counts when typed as it is (genre, label, comment, name).
    pub fn of_parts(title: &str, artist: &str, album: &str, rest: &str) -> Self {
        Self {
            title: Field::new(title),
            artist: Field::new(artist),
            album: Field::new(album),
            rest: fold(rest),
        }
    }
}

/// How well one query word matches one field (0 = not at all).
fn word_score(q: &str, field: &Field) -> u32 {
    let part = q.chars().count() >= 3;
    let mut best = 0;
    for w in &field.words {
        let w = w.as_str();
        let s = if w == q {
            100
        } else if w.starts_with(q) {
            80
        } else if part && w.contains(q) {
            55
        } else {
            0
        };
        best = best.max(s);
        if best == 100 {
            break;
        }
    }
    best
}

/// The track's score for `q` (`None` when a query word is found nowhere).
pub(crate) fn score(q: &Query, t: &TrackRecord) -> Option<u32> {
    if q.is_empty() {
        return Some(0);
    }
    score_folded(q, &Folded::of(t))
}

/// [`score`] on text folded beforehand.
pub(crate) fn score_folded(q: &Query, f: &Folded) -> Option<u32> {
    if q.is_empty() {
        return Some(0);
    }
    let mut total = 0;
    for w in &q.words {
        // Best place first: a title hit outweighs anything else.
        let t = word_score(w, &f.title) * 3;
        let s = if t >= 300 {
            t
        } else {
            t.max(word_score(w, &f.artist) * 2)
                .max(word_score(w, &f.album))
                .max(if f.rest.contains(w.as_str()) { 40 } else { 0 })
        };
        if s == 0 {
            return None;
        }
        total += s;
    }
    // The query as typed, in one piece.
    if q.words.len() > 1 || q.whole.len() >= 3 {
        if f.title.text.starts_with(&q.whole) {
            total += 150;
        } else if f.title.text.contains(&q.whole) || f.artist.text.contains(&q.whole) {
            total += 60;
        }
    }
    Some(total)
}

/// Indices of the tracks that match `q` with their scores, in list order
/// ([63]: over text folded once).
pub(crate) fn matches(q: &Query, folded: &[Folded]) -> Vec<(usize, u32)> {
    folded
        .iter()
        .enumerate()
        .filter_map(|(i, f)| score_folded(q, f).map(|s| (i, s)))
        .collect()
}

/// Keeps the tracks that match `q`, best first (a stable sort: equal
/// scores keep the order they came in).
pub(crate) fn filter_rank(rows: &mut Vec<TrackRecord>, q: &Query, rank: bool) {
    let mut scored: Vec<(u32, TrackRecord)> = rows
        .drain(..)
        .filter_map(|t| score(q, &t).map(|s| (s, t)))
        .collect();
    if rank {
        scored.sort_by(|a, b| b.0.cmp(&a.0));
    }
    rows.extend(scored.into_iter().map(|(_, t)| t));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, album: &str) -> TrackRecord {
        let mut t: TrackRecord = serde_json::from_value(serde_json::json!({
            "id": 1, "path": "", "content_hash": "", "file_size": 0, "format": null, "duration": 0.0,
            "sample_rate": 44100, "channels": 2, "bit_rate": null, "bits_per_sample": null,
            "tags": od_core::TrackTags::default(), "date_added": "", "play_count": 0, "last_played": null,
            "missing": false, "bpm": null, "key": null, "analysis_version": 0
        }))
        .unwrap();
        t.tags.title = title.into();
        t.tags.artist = artist.into();
        t.tags.album = album.into();
        t
    }

    fn titles(rows: &[TrackRecord]) -> Vec<&str> {
        rows.iter().map(|t| t.tags.title.as_str()).collect()
    }

    #[test]
    fn a_wrong_letter_is_not_a_match() {
        let q = |s| Query::new(s);
        let t = track("Midnight Express", "Nova Lines", "Night Works");
        assert!(score(&q("midnight"), &t).is_some());
        assert!(score(&q("midnigth"), &t).is_none(), "swapped letters");
        assert!(score(&q("midnght"), &t).is_none(), "a missing letter");
        assert!(score(&q("expres"), &t).is_some(), "a word start");
        assert!(score(&q("nvoa"), &t).is_none(), "a swap in a short word");
        assert!(score(&q("nxa"), &t).is_none());
        assert!(score(&q("ëxpréss"), &t).is_some(), "accents fold");
        let kink = track("Kink", "Someone", "");
        let wink = track("Wink", "Someone", "");
        assert!(score(&q("kink"), &kink).is_some());
        assert!(score(&q("kink"), &wink).is_none(), "one different letter");
        assert!(score(&q("kin"), &kink).is_some(), "the start of the word");
    }

    #[test]
    fn every_word_has_to_match_somewhere() {
        let t = track("Afterglow", "Mira Vale", "Summer");
        assert!(
            score(&Query::new("mira afterglow"), &t).is_some(),
            "across fields"
        );
        assert!(
            score(&Query::new("vale summer"), &t).is_some(),
            "artist and album"
        );
        assert!(score(&Query::new("mira techno"), &t).is_none());
        let mut g = t.clone();
        g.tags.genre = "Deep House".into();
        assert!(score(&Query::new("house"), &g).is_some(), "genre as typed");
    }

    #[test]
    fn good_matches_rank_first() {
        let mut rows = vec![
            track("Late Shift", "Night Crew", "Nightlife"),
            track("Nightdrive", "Mira Vale", ""),
            track("Night Drive", "Nova Lines", ""),
            track("Kninght", "Someone", ""),
            track("Unrelated", "Other", ""),
        ];
        filter_rank(&mut rows, &Query::new("night drive"), true);
        assert_eq!(titles(&rows)[0], "Night Drive", "{:?}", titles(&rows));
        assert!(!titles(&rows).contains(&"Unrelated"));

        let mut rows = vec![
            track("Album Song", "X", "Night"),
            track("Artist Song", "Night", ""),
            track("Night", "X", ""),
        ];
        filter_rank(&mut rows, &Query::new("night"), true);
        assert_eq!(
            titles(&rows),
            ["Night", "Artist Song", "Album Song"],
            "title, artist, album"
        );
    }

    #[test]
    fn unranked_keeps_the_list_order() {
        let mut rows = vec![track("B Night", "", ""), track("Night", "", "")];
        filter_rank(&mut rows, &Query::new("night"), false);
        assert_eq!(titles(&rows), ["B Night", "Night"]);
    }
}
