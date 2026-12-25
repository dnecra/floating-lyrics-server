//! Candidate matching and provider helpers, unified on top of [`crate::track_match`].

use serde_json::{Map, Value};

use crate::text::{value_f64, value_present, value_str};
use crate::track_match::{self, TrackQuery};

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|o| o.get(key))
}

/// How precisely a lyric payload is timed, following lrc.red's model:
/// `Word < Line < None`, so sorting puts word-synced first and plain last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LyricSync {
    Word,
    Line,
    None,
}

impl LyricSync {
    pub fn from_track_sync(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "word" => Self::Word,
            "line" => Self::Line,
            _ => Self::None,
        }
    }

    pub fn from_ttml_timing(value: &str) -> Self {
        Self::from_track_sync(value)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Line => "line",
            Self::None => "none",
        }
    }

    pub fn is_synced(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// The sync level of a lyric record or candidate.
/// Word-synced payloads win, then line-synced ones. Enhanced LRC stored under
/// `syncedLyrics` counts as word-synced even before it is split.
pub fn lyric_sync(item: &Value) -> LyricSync {
    let has = |key: &str| value_present(field(item, key));
    if has("wordSyncedLyrics") || has("wordSyncLyrics") || has("wordSynced") {
        return LyricSync::Word;
    }
    let synced = ["syncLyrics", "syncedLyrics", "synced"]
        .into_iter()
        .find(|key| has(key));
    if let Some(key) = synced {
        if let Some(Value::String(text)) = field(item, key) {
            if crate::lrc::has_word_sync_tags(text) {
                return LyricSync::Word;
            }
            if !crate::lrc::has_timed_lines(text) {
                return LyricSync::None;
            }
        }
        return LyricSync::Line;
    }
    LyricSync::None
}

fn duration_of(item: &Value) -> f64 {
    value_f64(field(item, "duration")).unwrap_or(0.0)
}

/// Filters and ranks search results deterministically via [`track_match`].
pub fn filter_lyrics_results(
    results: &[Value],
    search_artist: &str,
    search_title: &str,
    search_duration: f64,
) -> Vec<Value> {
    if results.is_empty() {
        return Vec::new();
    }
    let query = TrackQuery::new(search_artist, search_title, "", search_duration);
    let mut scored: Vec<_> = results
        .iter()
        .filter_map(|item| track_match::score_metadata(&query, item))
        .collect();
    track_match::rank(&mut scored);
    scored.into_iter().map(|s| s.item).collect()
}

/// Selects the best candidate (word-synced > line-synced, then closest duration).
pub fn select_best_match(candidates: &[Value], search_duration: f64) -> Option<Value> {
    if candidates.is_empty() {
        return None;
    }
    let mut synced: Vec<Value> = candidates
        .iter()
        .filter(|item| lyric_sync(item).is_synced())
        .cloned()
        .collect();
    if !synced.is_empty() {
        synced.sort_by(|a, b| {
            lyric_sync(a).cmp(&lyric_sync(b)).then_with(|| {
                if search_duration > 0.0 {
                    let da = (duration_of(a) - search_duration).abs();
                    let db = (duration_of(b) - search_duration).abs();
                    da.total_cmp(&db)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
        });
        return synced.into_iter().next();
    }
    candidates.first().cloned()
}

pub fn normalize_title_for_lyrics_fallback(title: &str) -> String {
    track_match::bare_title(title)
}

pub fn get_lyrics_provider(values: &[Option<&Value>]) -> String {
    for value in values.iter().flatten() {
        if let Value::String(s) = value {
            if !s.trim().is_empty() {
                return s.trim().to_lowercase();
            }
        }
        if let Value::Object(_) = value {
            if let Some(Value::String(provider)) = field(value, "provider") {
                if !provider.trim().is_empty() {
                    return provider.trim().to_lowercase();
                }
            }
        }
    }
    "lrclib".to_string()
}

pub fn with_lyrics_provider(data: &Value, provider: &str) -> Value {
    if !data.is_object() {
        return data.clone();
    }
    let mut object = data.as_object().cloned().unwrap_or_default();
    let resolved = get_lyrics_provider(&[Some(&Value::String(provider.to_string())), Some(data)]);
    object.insert("provider".into(), Value::String(resolved));
    crate::lrc::normalize_lyrics_data_for_cache(&Value::Object(object))
}

pub fn has_synced_lyrics(data: &Value) -> bool {
    lyric_sync(data).is_synced()
}

pub fn has_any_lyrics(data: &Value) -> bool {
    has_synced_lyrics(data) || value_present(field(data, "plainLyrics"))
}

pub fn build_lyrics_candidate_key(item: &Value) -> String {
    let provider = get_lyrics_provider(&[Some(item)]);
    let artist = value_str(field(item, "artistName")).trim().to_lowercase();
    let title = ["trackName", "name", "title"]
        .iter()
        .map(|k| value_str(field(item, k)))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let duration = duration_of(item);
    let sync = lyric_sync(item);
    let plain = value_present(field(item, "plainLyrics"));
    serde_json::json!([provider, artist, title, duration, sync.as_str(), plain]).to_string()
}

fn timestamp_tag_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[[^\]]*\]|<[^>]*>").expect("valid timestamp regex"))
}

/// The candidate's lyric text without timestamps, lowercased and whitespace-collapsed.
pub fn lyrics_text_fingerprint(item: &Value) -> Option<String> {
    let text = [
        "wordSyncedLyrics",
        "wordSyncLyrics",
        "wordSynced",
        "syncLyrics",
        "syncedLyrics",
        "synced",
    ]
    .iter()
    .find_map(|key| field(item, key))
    .and_then(|value| value.as_str())?;
    let without_tags = timestamp_tag_regex().replace_all(text, " ");
    let normalized = without_tags
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

pub fn is_lyrics_candidate_usable(item: &Value, duration: f64) -> bool {
    let item_duration = duration_of(item);
    duration == 0.0 || item_duration == 0.0 || (item_duration - duration).abs() <= 15.0
}

/// Only timed lyrics are carried over: word-synced first, then line-synced.
pub fn build_lyrics_data_from_candidate(item: &Value) -> Value {
    let mut object = Map::new();
    object.insert(
        "provider".into(),
        Value::String(get_lyrics_provider(&[Some(item)])),
    );
    for key in ["wordSyncedLyrics", "wordSyncLyrics", "wordSynced"] {
        if let Some(value) = field(item, key) {
            object.insert("wordSyncedLyrics".into(), value.clone());
            break;
        }
    }
    for key in ["syncLyrics", "syncedLyrics", "synced"] {
        if let Some(value) = field(item, key) {
            object.insert("syncedLyrics".into(), value.clone());
            break;
        }
    }
    crate::lrc::normalize_lyrics_data_for_cache(&Value::Object(object))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sync_model_follows_lrc_red() {
        assert_eq!(LyricSync::from_track_sync("word"), LyricSync::Word);
        assert_eq!(LyricSync::from_track_sync("line"), LyricSync::Line);
        assert_eq!(LyricSync::from_track_sync("none"), LyricSync::None);
        assert_eq!(LyricSync::from_ttml_timing("Word"), LyricSync::Word);
        assert!(LyricSync::Word < LyricSync::Line);
        assert!(LyricSync::Line < LyricSync::None);

        assert_eq!(
            lyric_sync(&json!({"wordSyncedLyrics": "[00:01.00] <00:01.00> a"})),
            LyricSync::Word
        );
        assert_eq!(
            lyric_sync(&json!({"syncedLyrics": "[00:01.00] a"})),
            LyricSync::Line
        );
        assert_eq!(
            lyric_sync(&json!({"syncedLyrics": "just words"})),
            LyricSync::None
        );
        assert_eq!(
            lyric_sync(&json!({"plainLyrics": "just words"})),
            LyricSync::None
        );
    }

    #[test]
    fn fallback_title_cleanup() {
        assert_eq!(normalize_title_for_lyrics_fallback("Song (Remastered)"), "Song");
        assert_eq!(normalize_title_for_lyrics_fallback("Song - Live"), "Song");
        assert_eq!(normalize_title_for_lyrics_fallback("Plain"), "Plain");
    }

    #[test]
    fn filters_by_artist() {
        let results = vec![
            json!({"artistName": "The Beatles", "trackName": "Help", "duration": 140, "syncedLyrics": "[00:01.00] x"}),
            json!({"artistName": "Other", "trackName": "Help", "duration": 140}),
        ];
        let filtered = filter_lyrics_results(&results, "Beatles, Something", "Help", 140.0);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0]["artistName"], "The Beatles");
    }

    #[test]
    fn candidate_key_is_stable() {
        let a = json!({"provider": "lrclib", "artistName": "A", "trackName": "T", "duration": 12.0, "syncedLyrics": "[00:01.00] x"});
        let b = json!({"provider": "LRCLIB", "artistName": " a ", "trackName": "t ", "duration": 12, "syncedLyrics": "[00:01.00] x"});
        assert_eq!(build_lyrics_candidate_key(&a), build_lyrics_candidate_key(&b));
    }

    #[test]
    fn duration_tolerance_for_synced_candidates() {
        let item = json!({"syncedLyrics": "[00:01.00] x", "duration": 100});
        assert!(is_lyrics_candidate_usable(&item, 110.0));
        assert!(!is_lyrics_candidate_usable(&item, 116.0));
    }

    #[test]
    fn lyric_text_fingerprint_ignores_timestamps() {
        let a = json!({"syncedLyrics": "[00:01.00] Hello world"});
        let b = json!({"syncedLyrics": "[00:01.05] hello   world"});
        let enhanced = json!({"wordSyncedLyrics": "[00:01.00] <00:01.00> Hello <00:01.50> world"});
        let other = json!({"syncedLyrics": "[00:01.00] Hello there"});
        assert_eq!(lyrics_text_fingerprint(&a), lyrics_text_fingerprint(&b));
        assert_eq!(lyrics_text_fingerprint(&a), lyrics_text_fingerprint(&enhanced));
        assert_ne!(lyrics_text_fingerprint(&a), lyrics_text_fingerprint(&other));
    }
}
