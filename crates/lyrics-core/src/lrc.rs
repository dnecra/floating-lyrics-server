//! LRC parsing/formatting and the lyrics-data normalisation used by every
//! cache in the Node implementation.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::js;
use crate::text::js_string_or_empty;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncedLine {
    pub time: f64,
    pub text: String,
    pub is_empty: bool,
    pub source_index: usize,
}

fn lrc_line_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        // JS `.` excludes \r, \n, U+2028 and U+2029.
        Regex::new(r"\[([0-9]+):([0-9]+)\.([0-9]+)\]([^\r\n\u{2028}\u{2029}]*)")
            .expect("valid LRC regex")
    })
}

fn word_tag_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<\s*[0-9]+:[0-9]+(?:\.[0-9]+)?\s*>").expect("valid word tag regex")
    })
}

/// Enhanced LRC carries per-word timestamps (`<mm:ss.xx>`). Returns the
/// word-synced source when present plus a line-level fallback with the word
/// tags stripped.
pub fn split_word_synced_lrc(text: &str) -> (Option<String>, String) {
    let regex = word_tag_regex();
    if !regex.is_match(text) {
        return (None, text.to_string());
    }
    // Tags leave whitespace on both sides of each boundary; keep one separator
    // so the line-level fallback reads like normal text.
    fn push(out: &mut String, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        let boundary = out
            .chars()
            .last()
            .map(|c| c.is_whitespace())
            .unwrap_or(true);
        out.push_str(if boundary { chunk.trim_start() } else { chunk });
    }
    let mut line_level = String::with_capacity(text.len());
    let mut cursor = 0;
    for tag in regex.find_iter(text) {
        push(&mut line_level, &text[cursor..tag.start()]);
        cursor = tag.end();
    }
    push(&mut line_level, &text[cursor..]);
    (Some(text.to_string()), line_level)
}

/// `parseSyncedLyricsForRomanization(source)`.
pub fn parse_synced_lyrics_for_romanization(source: Option<&Value>) -> Vec<SyncedLine> {
    let Some(source) = source else {
        return Vec::new();
    };
    match source {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let text = js_string_or_empty(item.get("text"));
                let trimmed = text.trim();
                let incoming_blank = item
                    .get("isEmpty")
                    .map(js::js_truthy)
                    .unwrap_or(false)
                    || item
                        .get("isSourceBlank")
                        .map(js::js_truthy)
                        .unwrap_or(false);
                let is_blank = incoming_blank || trimmed.is_empty();
                let time = item
                    .get("time")
                    .map(js::js_number)
                    .filter(|n| n.is_finite())
                    .unwrap_or(0.0);
                let source_index = item
                    .get("sourceIndex")
                    .map(js::js_number)
                    .filter(|n| n.is_finite())
                    .map(|n| n as usize)
                    .unwrap_or(index);
                SyncedLine {
                    time,
                    text,
                    is_empty: is_blank,
                    source_index,
                }
            })
            .collect(),
        Value::String(text) => {
            let re = lrc_line_regex();
            text.split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .enumerate()
                .filter_map(|(source_index, line)| {
                    let captures = re.captures(line)?;
                    let min: i64 = captures.get(1)?.as_str().parse().ok()?;
                    let sec: i64 = captures.get(2)?.as_str().parse().ok()?;
                    let fraction = captures.get(3)?.as_str();
                    let ms: i64 = fraction.parse().ok()?;
                    let divisor = if fraction.len() == 3 { 1000.0 } else { 100.0 };
                    let text = captures.get(4).map(|m| m.as_str()).unwrap_or("");
                    Some(SyncedLine {
                        time: (min * 60) as f64 + sec as f64 + ms as f64 / divisor,
                        is_empty: text.trim().is_empty(),
                        text: text.to_string(),
                        source_index,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Normalises CRLF to LF, mirroring `normalizeLineBreaks`.
pub fn normalize_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Strips trailing whitespace on every line, mirroring `normalizeWrappedText`.
pub fn normalize_wrapped_text(text: &str) -> String {
    normalize_line_breaks(text)
        .split('\n')
        .map(|line| line.trim_end_matches(|c: char| c.is_whitespace()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn nested<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|o| o.get(key))
}

/// JS `a || b || c` over optional fields.
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|v| js::js_truthy(v))
}

fn pad2(value: i64) -> String {
    format!("{value:02}")
}

/// `normalizeLyricsDataForCache(data)`.
pub fn normalize_lyrics_data_for_cache(data: &Value) -> Value {
    if !data.is_object() {
        return data.clone();
    }
    let mut normalized = Map::new();
    let synced_source = first_truthy(&[
        nested(data, "syncLyrics"),
        nested(data, "syncedLyrics"),
        nested(data, "synced"),
    ]);
    let word_synced_source = first_truthy(&[
        nested(data, "wordSyncedLyrics"),
        nested(data, "wordSyncLyrics"),
        nested(data, "wordSynced"),
    ]);

    match synced_source {
        Some(Value::Array(lines)) if !lines.is_empty() => {
            let lrc_lines: Vec<String> = lines
                .iter()
                .map(|line| {
                    let time = nested(line, "time").map(js::js_number).unwrap_or(f64::NAN);
                    let safe_time = if time.is_finite() { time.max(0.0) } else { 0.0 };
                    let min = (safe_time / 60.0).floor() as i64;
                    let sec = (safe_time % 60.0).floor() as i64;
                    let hundredths = ((safe_time - safe_time.floor()) * 100.0).floor() as i64;
                    let text = js_string_or_empty(nested(line, "text"));
                    format!("[{}:{}.{}] {}", pad2(min), pad2(sec), pad2(hundredths), text)                })
                .collect();
            normalized.insert(
                "syncedLyrics".into(),
                Value::String(normalize_wrapped_text(&lrc_lines.join("\n"))),
            );
        }
        Some(Value::String(text)) if !text.trim().is_empty() => {
            normalized.insert("syncedLyrics".into(), Value::String(normalize_wrapped_text(text)));
        }
        _ => {}
    }

    if let Some(Value::String(text)) = word_synced_source {
        if !text.trim().is_empty() {
            normalized.insert(
                "wordSyncedLyrics".into(),
                Value::String(normalize_wrapped_text(text)),
            );
        }
    }

    let plain = if let Some(Value::String(text)) = nested(data, "plainLyrics") {
        if !text.trim().is_empty() {
            Some(normalize_wrapped_text(text))
        } else {
            None
        }
    } else {
        None
    };
    let plain = plain.or_else(|| match nested(data, "plain") {
        Some(Value::Array(lines)) if !lines.is_empty() => Some(normalize_wrapped_text(
            &lines
                .iter()
                .map(js_string_or_empty_value)
                .collect::<Vec<_>>()
                .join("\n"),
        )),
        Some(Value::String(text)) if !text.trim().is_empty() => Some(normalize_wrapped_text(text)),
        _ => None,
    });
    let plain = plain.or_else(|| match nested(data, "lyrics") {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(normalize_wrapped_text(text)),
        _ => None,
    });
    if let Some(plain) = plain {
        normalized.insert("plainLyrics".into(), Value::String(plain));
    }

    if let Some(Value::String(provider)) = nested(data, "provider") {
        if !provider.trim().is_empty() {
            normalized.insert(
                "provider".into(),
                Value::String(provider.trim().to_lowercase()),
            );
        }
    }

    Value::Object(normalized)
}

fn js_string_or_empty_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `sanitizeLyricsCacheData(data)`.
pub fn sanitize_lyrics_cache_data(data: &Value) -> Value {
    if !data.is_object() {
        return data.clone();
    }
    let mut copy = data.as_object().cloned().unwrap_or_default();
    for key in [
        "romanizedSyncedLyrics",
        "romanizedPlainLyrics",
        "romanizedSyncLyrics",
        "translatedSyncedLyrics",
        "englishSyncedLyrics",
    ] {
        copy.remove(key);
    }
    normalize_lyrics_data_for_cache(&Value::Object(copy))
}

/// Formats a line array back into LRC, as `normalizeLyricsDataForCache` does.
pub fn format_lrc_line(time: f64, text: &str) -> String {
    let safe_time = if time.is_finite() { time.max(0.0) } else { 0.0 };
    let min = (safe_time / 60.0).floor() as i64;
    let sec = (safe_time % 60.0).floor() as i64;
    let hundredths = ((safe_time - safe_time.floor()) * 100.0).floor() as i64;
    format!("[{}:{}.{}] {}", pad2(min), pad2(sec), pad2(hundredths), text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_lrc_lines_and_indexes_all_lines() {
        let source = json!("[00:12.34] hello\r\nnot a tag\n[01:02.5] world");
        let lines = parse_synced_lyrics_for_romanization(Some(&source));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].time, 12.34);
        assert_eq!(lines[0].source_index, 0);
        // 1-digit fraction divides by 100, not 1000.
        assert_eq!(lines[1].time, 62.05);
        assert_eq!(lines[1].source_index, 2);
    }

    #[test]
    fn splits_word_synced_enhanced_lrc() {
        let enhanced = "[00:01.00] <00:01.00> hello <00:01.40> world\n[00:02.00] bye";
        let (word, line) = split_word_synced_lrc(enhanced);
        assert_eq!(word.as_deref(), Some(enhanced));
        assert_eq!(line, "[00:01.00] hello world\n[00:02.00] bye");

        let plain = "[00:01.00] hello";
        let (word, line) = split_word_synced_lrc(plain);
        assert!(word.is_none());
        assert_eq!(line, plain);
    }

    #[test]
    fn first_tag_wins_for_multi_tag_lines() {
        let source = json!("[00:01.00][00:02.00] text");
        let lines = parse_synced_lyrics_for_romanization(Some(&source));
        assert_eq!(lines[0].time, 1.0);
        assert_eq!(lines[0].text, "[00:02.00] text");
    }

    #[test]
    fn normalizes_arrays_to_lrc_using_floor() {
        let data = json!({ "syncedLyrics": [ { "time": 61.999, "text": "a" } ] });
        let normalized = normalize_lyrics_data_for_cache(&data);
        assert_eq!(normalized["syncedLyrics"], json!("[01:01.99] a"));
    }

    #[test]
    fn drops_empty_and_normalizes_provider() {
        let data = json!({ "plainLyrics": "  ", "provider": " LRCLib " });
        let normalized = normalize_lyrics_data_for_cache(&data);
        assert_eq!(normalized, json!({ "provider": "lrclib" }));
    }

    #[test]
    fn sanitize_removes_derived_fields() {
        let data = json!({
            "syncedLyrics": "[00:01.00] x",
            "romanizedSyncedLyrics": [1],
            "translatedSyncedLyrics": [2]
        });
        let sanitized = sanitize_lyrics_cache_data(&data);
        assert_eq!(sanitized, json!({ "syncedLyrics": "[00:01.00] x" }));
    }

    #[test]
    fn wrapped_text_strips_trailing_spaces_per_line() {
        assert_eq!(normalize_wrapped_text("a  \r\nb\t\n"), "a\nb\n");
    }
}
