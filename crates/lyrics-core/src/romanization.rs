//! Romanization pipeline glue. The actual language engines live in the
//! `lyrics-romanization` crate and are injected through the [`Romanizer`] trait.

use regex::Regex;
use serde_json::{Map, Value};

use crate::lrc::{normalize_lyrics_data_for_cache, normalize_wrapped_text, parse_synced_lyrics_for_romanization, SyncedLine};
use crate::text::{has_chinese, has_japanese, has_korean};

/// Pluggable romanization backend (implemented by the `lyrics-romanization` crate).
pub trait Romanizer: Send + Sync {
    fn detect_language(&self, text: &str) -> Option<String>;
    fn romanize_japanese(&self, text: &str) -> Option<String>;
    fn romanize_korean(&self, text: &str) -> Option<String>;
    fn romanize_chinese(&self, text: &str) -> Option<String>;
}

/// A backend that never romanizes (used on builds without dictionaries).
pub struct NoopRomanizer;

impl Romanizer for NoopRomanizer {
    fn detect_language(&self, _text: &str) -> Option<String> {
        None
    }
    fn romanize_japanese(&self, _text: &str) -> Option<String> {
        None
    }
    fn romanize_korean(&self, _text: &str) -> Option<String> {
        None
    }
    fn romanize_chinese(&self, _text: &str) -> Option<String> {
        None
    }
}

/// Romanizes one lyric line. Unambiguous scripts (Hiragana/Katakana, Hangul)
/// bypass statistical language detection; only Han-only lines consult Lingua
/// (unless `song_has_kana` already identifies the song as Japanese).
pub fn romanize_line(romanizer: &dyn Romanizer, text: &str, song_has_kana: bool) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    let ja = has_japanese(text);
    let ko = has_korean(text);
    let zh = has_chinese(text);
    if !ja && !ko && !zh {
        return text.to_string();
    }
    if ja {
        return romanizer
            .romanize_japanese(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string());
    }
    if ko {
        return romanizer
            .romanize_korean(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string());
    }
    // Han-only line: if the song uses Japanese kana, treat as Japanese Kanji.
    if song_has_kana {
        return romanizer
            .romanize_japanese(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string());
    }
    let detected = romanizer.detect_language(text).unwrap_or_default();
    match detected.as_str() {
        "ja" | "jpn" => romanizer
            .romanize_japanese(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string()),
        "ko" | "kor" => romanizer
            .romanize_korean(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string()),
        _ => romanizer
            .romanize_chinese(text)
            .filter(|out| !out.is_empty())
            .unwrap_or_else(|| text.to_string()),
    }
}

pub fn romanize_text_with_original_method(romanizer: &dyn Romanizer, text: &str) -> String {
    romanize_line(romanizer, text, false)
}

/// `isRomanizableLyricsData(data)`.
pub fn is_romanizable_lyrics_data(data: &Value) -> bool {
    let normalized = normalize_lyrics_data_for_cache(data);
    if let Some(Value::String(synced)) = normalized.get("syncedLyrics") {
        if !synced.is_empty() {
            let without_tags = tag_regex().replace_all(synced, " ");
            if has_japanese(&without_tags) || has_korean(&without_tags) || has_chinese(&without_tags) {
                return true;
            }
        }
    }
    let plain = normalized
        .get("plainLyrics")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    has_japanese(plain) || has_korean(plain) || has_chinese(plain)
}

fn tag_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[^\]]+\]").expect("valid tag regex"))
}

fn prefix_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\[[^\]]+\]\s*)([^\r\n\u{2028}\u{2029}]*)").expect("valid prefix regex")
    })
}

/// `romanizeSyncedLyricsText(syncedText)`.
pub fn romanize_synced_lyrics_text(romanizer: &dyn Romanizer, synced_text: &str) -> String {
    let normalized = normalize_wrapped_text(synced_text);
    let song_has_kana = has_japanese(&normalized);
    let re = prefix_regex();
    normalized
        .split('\n')
        .map(|line| match re.captures(line) {
            Some(captures) => {
                let prefix = captures.get(1).map(|m| m.as_str()).unwrap_or("");
                let lyric = captures.get(2).map(|m| m.as_str()).unwrap_or("");
                format!("{prefix}{}", romanize_line(romanizer, lyric, song_has_kana))
            }
            None => romanize_line(romanizer, line, song_has_kana),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `buildRomanizedLyricsData(data)`.
pub fn build_romanized_lyrics_data(romanizer: &dyn Romanizer, data: &Value) -> Value {
    let normalized = normalize_lyrics_data_for_cache(data);
    let mut out = Map::new();
    if let Some(Value::String(synced)) = normalized.get("syncedLyrics") {
        if !synced.is_empty() {
            out.insert(
                "syncedLyrics".into(),
                Value::String(romanize_synced_lyrics_text(romanizer, synced)),
            );
            return Value::Object(out);
        }
    }
    if let Some(Value::Array(lines)) = normalized.get("syncedLyrics") {
        if !lines.is_empty() {
            let mapped: Vec<Value> = lines
                .iter()
                .map(|line| {
                    let mut object = line.as_object().cloned().unwrap_or_default();
                    let text = object
                        .get("text")
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        })
                        .unwrap_or_default();
                    object.insert(
                        "text".into(),
                        Value::String(romanize_text_with_original_method(romanizer, &text)),
                    );
                    Value::Object(object)
                })
                .collect();
            out.insert("syncedLyrics".into(), Value::Array(mapped));
            return Value::Object(out);
        }
    }
    if let Some(Value::String(plain)) = normalized.get("plainLyrics") {
        if !plain.is_empty() {
            let romanized = normalize_wrapped_text(plain)
                .split('\n')
                .map(|line| romanize_text_with_original_method(romanizer, line))
                .collect::<Vec<_>>()
                .join("\n");
            out.insert("plainLyrics".into(), Value::String(romanized));
        }
    }
    Value::Object(out)
}

/// `attachRomanization(videoId, data)` minus the cache (the caller owns it).
pub fn attach_romanization_payload(data: &Value, payload: &Value) -> Value {
    let mut response = data.as_object().cloned().unwrap_or_default();
    if let Some(Value::String(synced)) = payload.get("syncedLyrics") {
        if !synced.is_empty() {
            let entries: Vec<Value> = parse_synced_lyrics_for_romanization(Some(&Value::String(synced.clone())))
                .into_iter()
                .map(|line: SyncedLine| {
                    serde_json::json!({
                        "time": line.time,
                        "text": line.text,
                        "sourceIndex": line.source_index,
                    })
                })
                .collect();
            response.insert("romanizedSyncedLyrics".into(), Value::Array(entries));
        }
    }
    if let Some(Value::String(plain)) = payload.get("plainLyrics") {
        if !plain.is_empty() {
            response.insert("romanizedPlainLyrics".into(), Value::String(plain.clone()));
        }
    }
    Value::Object(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct MockRomanizer;

    impl Romanizer for MockRomanizer {
        fn detect_language(&self, _text: &str) -> Option<String> {
            None
        }
        fn romanize_japanese(&self, text: &str) -> Option<String> {
            Some(format!("ja:{text}"))
        }
        fn romanize_korean(&self, text: &str) -> Option<String> {
            Some(format!("ko:{text}"))
        }
        fn romanize_chinese(&self, text: &str) -> Option<String> {
            Some(format!("zh:{text}"))
        }
    }

    #[test]
    fn keeps_lrc_prefix() {
        let out = romanize_synced_lyrics_text(&MockRomanizer, "[00:01.00] こんにちは");
        assert_eq!(out, "[00:01.00] ja:こんにちは");
    }

    #[test]
    fn detects_romanizable_data() {
        assert!(is_romanizable_lyrics_data(&json!({"plainLyrics": "こんにちは"})));
        assert!(!is_romanizable_lyrics_data(&json!({"plainLyrics": "hello"})));
    }

    #[test]
    fn attach_produces_indexed_entries() {
        let payload = json!({"syncedLyrics": "[00:01.00] 世界\n[00:02.00] こんにちは"});
        let data = json!({"syncedLyrics": "[00:01.00] 世界\n[00:02.00] こんにちは"});
        let out = attach_romanization_payload(&data, &payload);
        let entries = out["romanizedSyncedLyrics"].as_array().unwrap();
        assert_eq!(entries[0]["sourceIndex"], 0);
        assert_eq!(entries[1]["sourceIndex"], 1);
    }

    #[test]
    fn word_synced_lines_keep_separate_romanization_entries() {
        // The line-level fallback derived from enhanced LRC must keep one
        // line per source line, or romanization collapses into one entry.
        let data = json!({
            "wordSyncedLyrics": "[00:01.00] <00:01.00> こんにちは\n[00:02.00] <00:02.00> 世界"
        });
        let payload = build_romanized_lyrics_data(&MockRomanizer, &data);
        let out = attach_romanization_payload(&data, &payload);
        let entries = out["romanizedSyncedLyrics"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["sourceIndex"], 0);
        assert_eq!(entries[1]["sourceIndex"], 1);
    }
}
