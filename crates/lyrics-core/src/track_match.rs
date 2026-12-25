//! Query cleaning and candidate scoring shared by every lyrics provider.
//!
//! Rule of thumb: showing no lyrics is better than showing the wrong ones.
//! A candidate must pass the title, artist and duration gates before it is
//! ranked; ranking never rescues a candidate that failed a gate.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::lrc::parse_synced_lyrics_for_romanization;

/// Synced lyrics further than this from the playing track are mis-timed.
pub const SYNC_TOLERANCE_SECS: f64 = 8.0;
/// Plain text has no timing, so a different edit of the song is still useful.
pub const PLAIN_TOLERANCE_SECS: f64 = 60.0;
/// Cross-script artist names are only trusted with an almost exact duration.
const CROSS_SCRIPT_TOLERANCE_SECS: f64 = 2.0;

const MIN_TITLE: f64 = 0.8;
const MIN_ARTIST: f64 = 0.85;
const VERSION_PENALTY: f64 = 0.15;

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

macro_rules! re {
    ($pattern:expr) => {{
        static CELL: OnceLock<Regex> = OnceLock::new();
        regex(&CELL, $pattern)
    }};
}

// ----- text --------------------------------------------------------------

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_ascii_punctuation()
        || matches!(c,
            '\u{2010}'..='\u{205E}' | '\u{3000}'..='\u{303F}' | '\u{30FB}'
            | '¡' | '¿' | '«' | '»' | '·')
}

/// Lowercase, accent-folded, punctuation-free form that keeps every script.
pub fn normalize(value: &str) -> String {
    let folded: String = value
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .nfc()
        .collect();
    let mut out = String::with_capacity(folded.len());
    for c in folded.to_lowercase().chars() {
        match c {
            '\'' | '\u{2018}' | '\u{2019}' | '`' => {}
            '&' => out.push_str(" and "),
            c if is_separator(c) => out.push(' '),
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let next = (diagonal + cost).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// Similarity of two already-normalized strings, 0..=1.
fn similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    // "Part 1" and "Part 2" are one edit apart but are different songs.
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    if digits(a) != digits(b) {
        return 0.0;
    }
    let a: Vec<char> = a.chars().filter(|c| *c != ' ').collect();
    let b: Vec<char> = b.chars().filter(|c| *c != ' ').collect();
    if a == b {
        return 0.97;
    }
    // Capped below the "confident" bar: a near miss is never an exact match.
    (1.0 - levenshtein(&a, &b) as f64 / a.len().max(b.len()) as f64).min(0.95)
}

// ----- titles ------------------------------------------------------------

fn bracket_regex() -> &'static Regex {
    re!(r"\s*(?:\([^()]*\)|\[[^\[\]]*\]|\{[^{}]*\}|【[^】]*】|（[^）]*）)")
}

/// Bracket content that describes the upload, not the song.
fn noise_regex() -> &'static Regex {
    re!(r"(?i)\b(?:official|video|audio|lyrics?|visuali[sz]er|mv|m/v|hd|hq|4k|remaster(?:ed)?|feat|ft|featuring|prod|explicit|color coded|sub(?:bed|titles?)|soundtrack|ost)\b")
}

/// Words in a bracket or dash suffix that mean "a different recording".
fn version_regex() -> &'static Regex {
    re!(r"(?i)\b(live|remix|acoustic|instrumental|karaoke|sped[ -]?up|slowed|nightcore|demo|cover)\b")
}

/// ` - Remastered 2011`, ` - Radio Edit`, ` - Live at Wembley` ...
fn dash_qualifier_regex() -> &'static Regex {
    re!(r"(?i)\s+[-–—]\s+[^-–—]*\b(?:remaster(?:ed)?|version|live|edit|mix|remix|mono|stereo|acoustic|demo|instrumental|karaoke|sped up|slowed|from)\b.*$")
}

fn trailing_noise_regex() -> &'static Regex {
    re!(r"(?i)\s+(?:official\s+(?:music\s+|lyrics?\s+)?(?:video|audio|mv)|(?:lyrics?|music)\s+video)\s*$")
}

fn trailing_feat_regex() -> &'static Regex {
    re!(r"(?i)\s+(?:feat\.|ft\.|featuring\s).*$")
}

fn tidy(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Removes upload noise but keeps meaningful brackets such as `(Live)` or
/// `(I Can't Get No)`.
fn clean_title(title: &str) -> String {
    let without = bracket_regex().replace_all(title, |c: &regex::Captures| {
        if noise_regex().is_match(&c[0]) && !version_regex().is_match(&c[0]) {
            String::new()
        } else {
            c[0].to_string()
        }
    });
    let cut = without.split([' ', '　']).collect::<Vec<_>>().join(" ");
    let cut = cut.split(" | ").next().unwrap_or("");
    let cut = cut.split('｜').next().unwrap_or("");
    let cut = trailing_noise_regex().replace(cut.trim(), "");
    let cut = trailing_feat_regex().replace(&cut, "");
    let cleaned = tidy(&cut);
    if cleaned.is_empty() {
        tidy(title)
    } else {
        cleaned
    }
}

/// Also drops every bracket and version suffix: the last-resort spelling.
pub fn bare_title(title: &str) -> String {
    let cleaned = clean_title(title);
    let bare = bracket_regex().replace_all(&cleaned, "");
    let bare = tidy(&dash_qualifier_regex().replace(&bare, ""));
    if bare.is_empty() {
        cleaned
    } else {
        bare
    }
}

fn version_tags(title: &str) -> Vec<String> {
    let mut suffixes: Vec<&str> = bracket_regex().find_iter(title).map(|m| m.as_str()).collect();
    suffixes.extend(dash_qualifier_regex().find(title).map(|m| m.as_str()));
    let mut tags: Vec<String> = suffixes
        .iter()
        .flat_map(|s| version_regex().find_iter(s))
        .map(|m| m.as_str().to_lowercase().replace(['-', ' '], ""))
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

// ----- artists -----------------------------------------------------------

fn clean_artist(artist: &str) -> String {
    let cleaned = re!(r"(?i)(?:\s+[-–—]\s+topic|\s*vevo|\s+official)\s*$").replace(artist.trim(), "");
    let cleaned = tidy(&cleaned);
    if cleaned.is_empty() {
        tidy(artist)
    } else {
        cleaned
    }
}

/// The whole credit first, then each individual performer.
fn artist_variants(artist: &str) -> Vec<String> {
    let full = clean_artist(artist);
    let split = re!(r"(?i)\s*[,;、]\s*|\s+(?:&|and|x|×|/|vs\.?|feat\.?|ft\.?|featuring)\s+");
    let mut out = Vec::new();
    push_unique(&mut out, full.clone());
    for part in split.split(&full) {
        push_unique(&mut out, part.trim().to_string());
    }
    out
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.iter().any(|v| v.to_lowercase() == value.to_lowercase()) {
        list.push(value);
    }
}

fn artist_key(artist: &str) -> String {
    let normalized = normalize(artist);
    let words: Vec<&str> = normalized
        .split(' ')
        .filter(|w| *w != "and")
        .collect();
    match words.split_first() {
        Some((&"the", rest)) if !rest.is_empty() => rest.join(" "),
        _ => words.join(" "),
    }
}

fn is_latin(value: &str) -> bool {
    value
        .chars()
        .filter(|c| c.is_alphabetic())
        .all(|c| (c as u32) < 0x250)
}

fn artist_similarity(wanted: &[String], candidate: &str) -> f64 {
    let candidates = artist_variants(candidate);
    let mut best: f64 = 0.0;
    for (i, a) in wanted.iter().enumerate() {
        for (j, b) in candidates.iter().enumerate() {
            let mut score = similarity(&artist_key(a), &artist_key(b));
            // Matching only a secondary credit is weaker evidence.
            if i > 0 || j > 0 {
                score *= 0.95;
            }
            best = best.max(score);
        }
    }
    best
}

// ----- query -------------------------------------------------------------

/// Everything we know about the playing track, cleaned up once.
#[derive(Debug, Clone)]
pub struct TrackQuery {
    /// `(artist, title)` spellings to search for, most trustworthy first.
    pub pairs: Vec<(String, String)>,
    pub album: String,
    pub duration: f64,
    titles: Vec<String>,
    artists: Vec<String>,
    versions: Vec<String>,
    /// Second reading of `A - B` metadata, judged as a whole so that its
    /// artist can never be combined with the first reading's title.
    alternate: Option<Box<TrackQuery>>,
}

impl TrackQuery {
    pub fn new(artist: &str, title: &str, album: &str, duration: f64) -> Self {
        let artists = artist_variants(artist);
        let primary = artists.first().cloned().unwrap_or_default();
        let mut main_title = clean_title(title);
        // `Artist - Title` video names, in either order.
        let mut guess: Option<(String, String)> = None;
        let split = re!(r"\s+[-–—]\s+")
            .splitn(&main_title, 2)
            .map(str::to_string)
            .collect::<Vec<_>>();
        if let [left, right] = split.as_slice() {
            if artist_similarity(&artists, left) >= MIN_ARTIST {
                main_title = right.clone();
            } else if artist_similarity(&artists, right) >= MIN_ARTIST {
                main_title = left.clone();
            } else if !dash_qualifier_regex().is_match(&main_title) {
                // The "artist" may be an uploader channel: try the title's own.
                guess = Some((left.clone(), right.clone()));
            }
        }

        let mut titles = Vec::new();
        push_unique(&mut titles, main_title.clone());
        push_unique(&mut titles, bare_title(&main_title));
        // Japanese uploads quote the song name: YOASOBI「夜に駆ける」
        if let Some(quoted) = re!(r"[「『]([^」』]+)[」』]").captures(title) {
            push_unique(&mut titles, quoted[1].to_string());
        }

        let mut pairs: Vec<(String, String)> = Vec::new();
        for t in &titles {
            pairs.push((primary.clone(), t.clone()));
        }
        // Individual performers, when the full credit is not what providers use.
        for a in artists.iter().skip(1).take(3) {
            pairs.push((a.clone(), titles.last().cloned().unwrap_or_default()));
        }

        let alternate = guess.map(|(a, t)| Box::new(TrackQuery::new(&a, &t, album, duration)));
        if let Some(other) = &alternate {
            let (a, t) = other.primary();
            pairs.push((a.to_string(), t.to_string()));
        }

        Self {
            pairs,
            album: album.trim().to_string(),
            duration,
            titles,
            artists,
            versions: version_tags(title),
            alternate,
        }
    }

    pub fn primary(&self) -> (&str, &str) {
        self.pairs
            .first()
            .map(|(a, t)| (a.as_str(), t.as_str()))
            .unwrap_or(("", ""))
    }

    pub fn title_variants(&self) -> &[String] {
        &self.titles
    }

    pub fn title_score(&self, candidate: &str) -> f64 {
        let mut spellings = vec![clean_title(candidate), bare_title(candidate)];
        // Some databases store `Artist - Title` in the title field.
        if let Some((left, right)) = candidate.split_once(" - ") {
            if artist_similarity(&self.artists, left) >= MIN_ARTIST {
                spellings.push(bare_title(right));
            }
        }
        let mut best: f64 = 0.0;
        for wanted in &self.titles {
            let wanted = normalize(wanted);
            for spelling in &spellings {
                best = best.max(similarity(&wanted, &normalize(spelling)));
            }
        }
        if version_tags(candidate) != self.versions {
            best -= VERSION_PENALTY;
        }
        best
    }

    pub fn duration_delta(&self, candidate: f64) -> Option<f64> {
        (self.duration > 0.0 && candidate > 0.0).then(|| (self.duration - candidate).abs())
    }
}

// ----- candidates --------------------------------------------------------

/// A candidate that passed every gate. `item` only carries lyrics that are
/// safe to show for this track.
#[derive(Debug, Clone)]
pub struct Scored {
    pub item: Value,
    pub confident: bool,
    pub synced: bool,
    pub sync: crate::matching::LyricSync,
    pub score: f64,
    pub delta: Option<f64>,
}

impl Scored {
    /// Good enough to stop searching.
    pub fn is_final(&self) -> bool {
        self.confident && self.synced && self.delta.map_or(true, |d| d <= 3.0)
    }

    pub fn label(&self) -> String {
        format!(
            "{} - {}",
            text_field(&self.item, "trackName"),
            text_field(&self.item, "artistName")
        )
    }
}

fn text_field<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn has_timestamps(lrc: &str) -> bool {
    !parse_synced_lyrics_for_romanization(Some(&Value::String(lrc.to_string()))).is_empty()
}

fn strip_timestamps(lrc: &str) -> String {
    let tags = re!(r"(?m)^(?:\[[^\]\n]*\])+[ \t]*");
    tags.replace_all(lrc, "").trim().to_string()
}

/// Gates and scores one LRCLIB- or lrc.red-shaped record.
pub fn score(query: &TrackQuery, item: &Value) -> Option<Scored> {
    score_reading(query, item).or_else(|| {
        let mut scored = score(query.alternate.as_deref()?, item)?;
        scored.confident = false;
        Some(scored)
    })
}

/// Gates and scores metadata only (used before downloading lyrics from lrc.red).
pub fn score_metadata(query: &TrackQuery, item: &Value) -> Option<Scored> {
    score_metadata_reading(query, item).or_else(|| {
        let mut scored = score_metadata(query.alternate.as_deref()?, item)?;
        scored.confident = false;
        Some(scored)
    })
}

fn score_metadata_reading(query: &TrackQuery, item: &Value) -> Option<Scored> {
    if crate::text::value_present(item.get("instrumental")) {
        return None;
    }
    let name = ["trackName", "name", "title"]
        .iter()
        .map(|k| text_field(item, k))
        .find(|s| !s.is_empty())?;
    let artist = text_field(item, "artistName");
    let delta = query.duration_delta(crate::text::value_f64(item.get("duration")).unwrap_or(0.0));
    if delta.is_some_and(|d| d > 15.0) {
        return None;
    }

    let title_score = query.title_score(name);
    if title_score < MIN_TITLE {
        return None;
    }
    let mut artist_score = artist_similarity(&query.artists, artist);
    if artist_score < MIN_ARTIST {
        let wanted = query.artists.first().map(String::as_str).unwrap_or("");
        let incomparable = wanted.is_empty() || is_latin(wanted) != is_latin(artist);
        let exact_cut = delta.is_some_and(|d| d <= CROSS_SCRIPT_TOLERANCE_SECS);
        if !(incomparable && exact_cut && title_score >= 0.97) {
            return None;
        }
        artist_score = 0.5;
    }

    let closeness = delta.map_or(0.5, |d| 1.0 - d.min(30.0) / 30.0);
    let album = !query.album.is_empty()
        && normalize(&query.album) == normalize(text_field(item, "albumName"));
    let sync = crate::matching::lyric_sync(item);
    Some(Scored {
        confident: title_score >= 0.97 && artist_score >= 0.9,
        synced: sync.is_synced(),
        sync,
        score: title_score * 0.55
            + artist_score * 0.3
            + closeness * 0.15
            + if album { 0.03 } else { 0.0 },
        item: item.clone(),
        delta,
    })
}

fn score_reading(query: &TrackQuery, item: &Value) -> Option<Scored> {
    if crate::text::value_present(item.get("instrumental")) {
        return None;
    }
    let name = ["trackName", "name", "title"]
        .iter()
        .map(|k| text_field(item, k))
        .find(|s| !s.is_empty())?;
    let artist = text_field(item, "artistName");
    let delta = query.duration_delta(crate::text::value_f64(item.get("duration")).unwrap_or(0.0));

    let title_score = query.title_score(name);
    if title_score < MIN_TITLE {
        return None;
    }
    let mut artist_score = artist_similarity(&query.artists, artist);
    if artist_score < MIN_ARTIST {
        // 米津玄師 vs Kenshi Yonezu cannot be compared as text.
        let wanted = query.artists.first().map(String::as_str).unwrap_or("");
        let incomparable = wanted.is_empty() || is_latin(wanted) != is_latin(artist);
        let exact_cut = delta.is_some_and(|d| d <= CROSS_SCRIPT_TOLERANCE_SECS);
        if !(incomparable && exact_cut && title_score >= 0.97) {
            return None;
        }
        artist_score = 0.5;
    }

    let synced_text = text_field(item, "syncedLyrics");
    let plain_text = text_field(item, "plainLyrics");
    let detected_sync = crate::matching::lyric_sync(item);
    let synced = delta.map_or(true, |d| d <= SYNC_TOLERANCE_SECS)
        && (detected_sync.is_synced() || has_timestamps(synced_text));
    let mut item = item.clone();
    let object = item.as_object_mut()?;
    let sync = if synced {
        if detected_sync.is_synced() {
            detected_sync
        } else {
            crate::matching::LyricSync::Line
        }
    } else {
        if delta.is_some_and(|d| d > PLAIN_TOLERANCE_SECS) {
            return None;
        }
        let plain = if plain_text.trim().is_empty() {
            strip_timestamps(synced_text)
        } else {
            plain_text.to_string()
        };
        if plain.is_empty() {
            return None;
        }
        object.remove("syncedLyrics");
        object.remove("wordSyncedLyrics");
        object.insert("plainLyrics".into(), Value::String(plain));
        crate::matching::LyricSync::None
    };

    let closeness = delta.map_or(0.5, |d| 1.0 - d.min(30.0) / 30.0);
    let album = !query.album.is_empty()
        && normalize(&query.album) == normalize(text_field(&item, "albumName"));
    Some(Scored {
        confident: title_score >= 0.97 && artist_score >= 0.9,
        synced,
        sync,
        score: title_score * 0.55
            + artist_score * 0.3
            + closeness * 0.15
            + if album { 0.03 } else { 0.0 },
        item,
        delta,
    })
}

/// Best first: word-synced > line-synced > plain, then confident match, then score, then duration closeness.
pub fn rank(candidates: &mut [Scored]) {
    candidates.sort_by(|a, b| {
        a.sync
            .cmp(&b.sync)
            .then_with(|| b.confident.cmp(&a.confident))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| {
                a.delta
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&b.delta.unwrap_or(f64::INFINITY))
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(artist: &str, title: &str) -> (String, String) {
        let q = TrackQuery::new(artist, title, "", 0.0);
        let (a, t) = q.primary();
        (a.to_string(), t.to_string())
    }

    #[test]
    fn cleans_video_metadata_without_damaging_titles() {
        let pair = |a: &str, t: &str| (a.to_string(), t.to_string());
        assert_eq!(
            primary("ColdplayVEVO", "Coldplay - Yellow (Official Video)"),
            pair("Coldplay", "Yellow")
        );
        assert_eq!(primary("Taylor Swift", "Anti-Hero"), pair("Taylor Swift", "Anti-Hero"));
        assert_eq!(
            primary("The Rolling Stones", "(I Can't Get No) Satisfaction - Remastered 2009").1,
            "(I Can't Get No) Satisfaction - Remastered 2009"
        );
        assert_eq!(primary("A", "6 ft Under").1, "6 ft Under");
    }

    #[test]
    fn title_guess_never_mixes_the_two_readings() {
        let q = TrackQuery::new("Real Artist", "Love - Story", "", 200.0);
        let other_song = serde_json::json!({
            "trackName": "Story", "artistName": "Real Artist", "duration": 200, "plainLyrics": "x"
        });
        assert!(score(&q, &other_song).is_none());
        // An uploader channel as "artist" still works.
        let q = TrackQuery::new("7clouds", "Coldplay - Yellow", "", 269.0);
        let song = serde_json::json!({
            "trackName": "Yellow", "artistName": "Coldplay", "duration": 269, "plainLyrics": "x"
        });
        assert!(score(&q, &song).is_some());
    }

    #[test]
    fn accepts_spelling_differences() {
        let q = TrackQuery::new("Beyoncé", "Halo", "", 0.0);
        assert!(score(&q, &serde_json::json!({
            "trackName": "Halo (Remastered)", "artistName": "Beyonce", "plainLyrics": "x"
        }))
        .is_some());
        let q = TrackQuery::new("Florence + The Machine", "Dog Days Are Over", "", 0.0);
        assert!(score(&q, &serde_json::json!({
            "trackName": "Dog Days are Over", "artistName": "Florence and the Machine",
            "plainLyrics": "x"
        }))
        .is_some());
    }

    #[test]
    fn numbered_parts_are_different_songs() {
        let q = TrackQuery::new("A", "Interlude Part 1", "", 0.0);
        assert!(q.title_score("Interlude Part 2") < MIN_TITLE);
    }

    #[test]
    fn cross_script_artist_needs_exact_title_and_duration() {
        let item = serde_json::json!({
            "trackName": "Lemon", "artistName": "米津玄師", "duration": 256, "plainLyrics": "x"
        });
        assert!(score(&TrackQuery::new("Kenshi Yonezu", "Lemon", "", 255.0), &item).is_some());
        assert!(score(&TrackQuery::new("Kenshi Yonezu", "Lemon", "", 240.0), &item).is_none());
    }

    #[test]
    fn mistimed_sync_is_demoted_to_plain_text() {
        let q = TrackQuery::new("A", "Song", "", 200.0);
        let item = serde_json::json!({
            "trackName": "Song", "artistName": "A", "duration": 230,
            "syncedLyrics": "[00:01.00] one\n[00:02.00] two"
        });
        let scored = score(&q, &item).unwrap();
        assert!(!scored.synced);
        assert_eq!(scored.item["plainLyrics"], "one\ntwo");
        assert!(scored.item.get("syncedLyrics").is_none());
    }
}
