//! LRC parsing/formatting, cache normalization, and canonical structured `LyricLine` model.

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::text::{is_note_or_blank, value_f64, value_present, value_str};

/// Gap between two text lines (ms) above which a mid-gap instrumental blank is injected.
const GAP_FILL_THRESHOLD_MS: i64 = 20_000;
/// Offset from the previous line (ms) where an injected blank is placed.
const BLANK_TARGET_GAP_MS: i64 = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncedLine {
    pub time: f64,
    pub text: String,
    pub is_empty: bool,
    pub source_index: usize,
}

/// One timed word (or whitespace-separated token) from enhanced LRC, in ms.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TimedWord {
    pub t: i64,
    pub text: String,
}

/// Canonical lyric line consumed directly by the Svelte frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub t: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roma: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<TimedWord>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blank: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injected: Option<&'static str>,
}

fn lrc_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\[([0-9]+):([0-9]+)(?:[.:]([0-9]+))?\]([^\r\n\u{2028}\u{2029}]*)$")
            .expect("valid LRC regex")
    })
}

fn word_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<\s*([0-9]+):([0-9]+)(?:[.:]([0-9]+))?\s*>").expect("valid word tag regex")
    })
}

fn timed_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\[[0-9]+:[0-9]+(?:[.:][0-9]+)?\]").expect("valid timed line regex")
    })
}

/// Parses minutes, seconds, and an optional fractional string (`5` -> 500ms, `05` -> 50ms, `123` -> 123ms).
fn parse_tag_ms(min: &str, sec: &str, frac: Option<&str>) -> Option<i64> {
    let m: i64 = min.parse().ok()?;
    let s: i64 = sec.parse().ok()?;
    let ms: i64 = match frac {
        Some(f) if !f.is_empty() => {
            let mut padded = [b'0'; 3];
            for (slot, byte) in padded.iter_mut().zip(f.bytes().take(3)) {
                *slot = byte;
            }
            std::str::from_utf8(&padded).ok()?.parse().ok()?
        }
        _ => 0,
    };
    Some((m * 60 + s) * 1000 + ms)
}

/// Whether `text` carries enhanced-LRC word timestamps (`<mm:ss.xx>`).
pub fn has_word_sync_tags(text: &str) -> bool {
    word_tag_regex().is_match(text)
}

/// Whether `text` has at least one timed LRC line (`[mm:ss.xx]` or `[mm:ss]`).
pub fn has_timed_lines(text: &str) -> bool {
    timed_line_regex().is_match(text)
}

/// Enhanced LRC carries per-word timestamps (`<mm:ss.xx>`). Returns the
/// word-synced source when present plus a line-level fallback with the word
/// tags stripped.
pub fn split_word_synced_lrc(text: &str) -> (Option<String>, String) {
    let regex = word_tag_regex();
    if !regex.is_match(text) {
        return (None, text.to_string());
    }
    fn strip_line(line: &str) -> String {
        let regex = word_tag_regex();
        fn push(out: &mut String, chunk: &str) {
            if chunk.is_empty() {
                return;
            }
            let boundary = out
                .chars()
                .last()
                .map(char::is_whitespace)
                .unwrap_or(true);
            out.push_str(if boundary { chunk.trim_start() } else { chunk });
        }
        let mut out = String::with_capacity(line.len());
        let mut cursor = 0;
        for tag in regex.find_iter(line) {
            push(&mut out, &line[cursor..tag.start()]);
            cursor = tag.end();
        }
        push(&mut out, &line[cursor..]);
        out
    }
    let line_level = text.split('\n').map(strip_line).collect::<Vec<_>>().join("\n");
    (Some(text.to_string()), line_level)
}

/// Splits one enhanced-LRC line body into plain text and per-word timestamps.
fn split_word_tags(source: &str, line_ms: i64) -> (String, Vec<TimedWord>) {
    if !source.contains('<') {
        return (source.to_string(), Vec::new());
    }
    let regex = word_tag_regex();
    let mut words = Vec::new();
    let mut text = String::with_capacity(source.len());
    let mut cursor = 0usize;
    let mut time = line_ms;

    let mut push = |chunk: &str, at: i64| {
        if chunk.is_empty() {
            return;
        }
        let value = if text.is_empty() || text.chars().last().is_some_and(char::is_whitespace) {
            chunk.trim_start()
        } else {
            chunk
        };
        if value.is_empty() {
            return;
        }
        text.push_str(value);
        words.push(TimedWord {
            t: at,
            text: value.to_string(),
        });
    };

    for caps in regex.captures_iter(source) {
        let m = caps.get(0).unwrap();
        push(&source[cursor..m.start()], time);
        if let Some(next_ms) = parse_tag_ms(
            caps.get(1).map_or("0", |g| g.as_str()),
            caps.get(2).map_or("0", |g| g.as_str()),
            caps.get(3).map(|g| g.as_str()),
        ) {
            time = next_ms;
        }
        cursor = m.end();
    }
    push(&source[cursor..], time);
    (text, words)
}

/// Parses synced LRC text or `{time, text, sourceIndex}[]` into [`SyncedLine`]s.
pub fn parse_synced_lyrics_for_romanization(source: Option<&Value>) -> Vec<SyncedLine> {
    let Some(source) = source else {
        return Vec::new();
    };
    match source {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let text = value_str(item.get("text"));
                let incoming_blank =
                    value_present(item.get("isEmpty")) || value_present(item.get("isSourceBlank"));
                let is_blank = incoming_blank || text.trim().is_empty();
                let time = value_f64(item.get("time")).unwrap_or(0.0);
                let source_index = value_f64(item.get("sourceIndex"))
                    .map(|n| n.max(0.0) as usize)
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
                    let ms = parse_tag_ms(
                        captures.get(1)?.as_str(),
                        captures.get(2)?.as_str(),
                        captures.get(3).map(|m| m.as_str()),
                    )?;
                    let text = captures.get(4).map(|m| m.as_str()).unwrap_or("");
                    Some(SyncedLine {
                        time: (ms as f64) / 1000.0,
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

struct ParsedLine {
    t: i64,
    text: String,
    source_index: usize,
    words: Vec<TimedWord>,
}

fn parse_lrc_detailed(source: &str) -> Vec<ParsedLine> {
    let re = lrc_line_regex();
    source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .enumerate()
        .filter_map(|(source_index, raw)| {
            let caps = re.captures(raw)?;
            let t = parse_tag_ms(
                caps.get(1)?.as_str(),
                caps.get(2)?.as_str(),
                caps.get(3).map(|m| m.as_str()),
            )?;
            let body = caps.get(4).map(|m| m.as_str()).unwrap_or("");
            let (text, words) = split_word_tags(body, t);
            Some(ParsedLine {
                t,
                text: text.trim().to_string(),
                source_index,
                words,
            })
        })
        .collect()
}

fn parse_assist_maps(value: Option<&Value>) -> (HashMap<usize, String>, HashMap<i64, String>) {
    let mut by_source = HashMap::new();
    let mut by_time = HashMap::new();
    let Some(value) = value else {
        return (by_source, by_time);
    };
    match value {
        Value::String(text) => {
            for line in parse_lrc_detailed(text) {
                if !line.text.is_empty() {
                    by_source.insert(line.source_index, line.text.clone());
                    by_time.insert(line.t, line.text);
                }
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                let Some(text) = entry.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let t_ms = value_f64(entry.get("time"))
                    .map(|s| (s * 1000.0).round() as i64)
                    .or_else(|| entry.get("t").and_then(Value::as_i64));
                if let Some(idx) = entry
                    .get("sourceIndex")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                {
                    by_source.insert(idx, trimmed.to_string());
                }
                if let Some(ms) = t_ms {
                    by_time.insert(ms, trimmed.to_string());
                }
            }
        }
        _ => {}
    }
    (by_source, by_time)
}

/// Builds the canonical structured `LyricLine` array (sorted, assist-merged,
/// blank-collapsed, and instrumental-gap-injected) so the frontend does zero LRC parsing.
pub fn build_structured_lines(data: &Value, duration_seconds: f64) -> Vec<LyricLine> {
    let Some(obj) = data.as_object() else {
        return Vec::new();
    };
    let word_src = ["wordSyncedLyrics", "wordSyncLyrics", "wordSynced"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty());
    let line_src = ["syncedLyrics", "syncLyrics", "synced"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty());

    let mut main = word_src.map(parse_lrc_detailed).unwrap_or_default();
    if main.is_empty() {
        main = line_src.map(parse_lrc_detailed).unwrap_or_default();
    }
    if main.is_empty() {
        return Vec::new();
    }

    let (roma_by_src, roma_by_time) =
        parse_assist_maps(obj.get("romanizedSyncedLyrics").or_else(|| obj.get("romanizedLyrics")));
    let (tr_by_src, tr_by_time) =
        parse_assist_maps(obj.get("translatedSyncedLyrics").or_else(|| obj.get("translatedLines")));

    main.sort_by_key(|line| line.t);

    let mut mapped: Vec<LyricLine> = main
        .into_iter()
        .map(|line| {
            let roma = roma_by_src
                .get(&line.source_index)
                .or_else(|| roma_by_time.get(&line.t))
                .filter(|r| !r.is_empty() && r.as_str() != line.text)
                .cloned();
            let tr = tr_by_src
                .get(&line.source_index)
                .or_else(|| tr_by_time.get(&line.t))
                .filter(|t| {
                    !t.is_empty()
                        && t.as_str() != line.text
                        && roma.as_deref() != Some(t.as_str())
                })
                .cloned();
            let blank = is_note_or_blank(&line.text);
            LyricLine {
                t: line.t,
                text: line.text,
                roma,
                tr,
                words: (!line.words.is_empty()).then_some(line.words),
                blank,
                injected: None,
            }
        })
        .collect();

    // Collapse consecutive blank lines; a leading blank starts at 0.
    let mut collapsed: Vec<LyricLine> = Vec::with_capacity(mapped.len());
    for line in mapped.drain(..) {
        if line.blank && collapsed.last().is_some_and(|prev| prev.blank) {
            continue;
        }
        collapsed.push(line);
    }
    if let Some(first) = collapsed.first_mut() {
        if first.blank && first.t > 0 {
            first.t = 0;
        }
    }
    if collapsed.is_empty() {
        return collapsed;
    }

    // Inject leading, mid-gap (> 20s), and trailing instrumental blanks.
    let mut out = Vec::with_capacity(collapsed.len() + 4);
    if !collapsed[0].blank && collapsed[0].t > 0 {
        out.push(LyricLine {
            t: 0,
            text: String::new(),
            roma: None,
            tr: None,
            words: None,
            blank: true,
            injected: Some("leading"),
        });
    }
    for i in 0..collapsed.len() {
        let cur_t = collapsed[i].t;
        let cur_blank = collapsed[i].blank;
        let next_info = collapsed.get(i + 1).map(|n| (n.t, n.blank));
        out.push(collapsed[i].clone());
        if let Some((next_t, next_blank)) = next_info {
            if !cur_blank && !next_blank && next_t - cur_t > GAP_FILL_THRESHOLD_MS {
                let blank_t = cur_t + BLANK_TARGET_GAP_MS;
                if blank_t < next_t {
                    out.push(LyricLine {
                        t: blank_t,
                        text: String::new(),
                        roma: None,
                        tr: None,
                        words: None,
                        blank: true,
                        injected: Some("mid"),
                    });
                }
            }
        }
    }
    if let Some(last) = collapsed.last() {
        if !last.blank {
            let limit = if duration_seconds.is_finite() && duration_seconds > 0.0 {
                (duration_seconds * 1000.0).round() as i64
            } else {
                0
            };
            let mut trailing = last.t + BLANK_TARGET_GAP_MS;
            if limit > 0 && trailing > limit {
                trailing = (limit - 50).max(0);
            }
            out.push(LyricLine {
                t: trailing,
                text: String::new(),
                roma: None,
                tr: None,
                words: None,
                blank: true,
                injected: Some("trailing"),
            });
        }
    }
    out
}

/// Attaches the canonical `lines` array onto a lyrics response JSON object.
pub fn attach_structured_lines(mut data: Value, duration_seconds: f64) -> Value {
    let lines = build_structured_lines(&data, duration_seconds);
    if let Some(obj) = data.as_object_mut() {
        if let Ok(value) = serde_json::to_value(&lines) {
            obj.insert("lines".into(), value);
        }
    }
    data
}

/// Normalises CRLF/CR to LF.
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

/// Strips trailing whitespace on every line.
pub fn normalize_wrapped_text(text: &str) -> String {
    normalize_line_breaks(text)
        .split('\n')
        .map(|line| line.trim_end_matches(char::is_whitespace))
        .collect::<Vec<_>>()
        .join("\n")
}

fn nested<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|o| o.get(key))
}

fn first_present<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|v| value_present(Some(v)))
}

fn pad2(value: i64) -> String {
    format!("{value:02}")
}

/// Normalises a lyrics payload to canonical cache keys (`syncedLyrics`, `wordSyncedLyrics`, `plainLyrics`, `provider`).
pub fn normalize_lyrics_data_for_cache(data: &Value) -> Value {
    if !data.is_object() {
        return data.clone();
    }
    let mut normalized = Map::new();
    let synced_source = first_present(&[
        nested(data, "syncLyrics"),
        nested(data, "syncedLyrics"),
        nested(data, "synced"),
    ]);
    let explicit_word_sync = first_present(&[
        nested(data, "wordSyncedLyrics"),
        nested(data, "wordSyncLyrics"),
        nested(data, "wordSynced"),
    ])
    .and_then(|value| value.as_str())
    .map(str::to_string);
    let mut derived_word_sync: Option<String> = None;

    match synced_source {
        Some(Value::Array(lines)) if !lines.is_empty() => {
            let lrc_lines: Vec<String> = lines
                .iter()
                .map(|line| {
                    let safe_time = value_f64(nested(line, "time")).unwrap_or(0.0).max(0.0);
                    let text = value_str(nested(line, "text"));
                    format_lrc_line(safe_time, &text)
                })
                .collect();
            normalized.insert(
                "syncedLyrics".into(),
                Value::String(normalize_wrapped_text(&lrc_lines.join("\n"))),
            );
        }
        Some(Value::String(text)) if !text.trim().is_empty() => {
            let (word_sync, line_sync) = split_word_synced_lrc(text);
            derived_word_sync = word_sync;
            normalized.insert(
                "syncedLyrics".into(),
                Value::String(normalize_wrapped_text(&line_sync)),
            );
        }
        _ => {}
    }

    if let Some(text) = explicit_word_sync.or(derived_word_sync) {
        if !text.trim().is_empty() {
            normalized.insert(
                "wordSyncedLyrics".into(),
                Value::String(normalize_wrapped_text(&text)),
            );
        }
    }

    if !normalized.contains_key("syncedLyrics") {
        let line_sync = normalized
            .get("wordSyncedLyrics")
            .and_then(|value| value.as_str())
            .map(|word_sync| split_word_synced_lrc(word_sync).1)
            .map(|line_sync| normalize_wrapped_text(&line_sync))
            .filter(|line_sync| !line_sync.trim().is_empty());
        if let Some(line_sync) = line_sync {
            normalized.insert("syncedLyrics".into(), Value::String(line_sync));
        }
    }

    let plain = nested(data, "plainLyrics")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .map(normalize_wrapped_text)
        .or_else(|| match nested(data, "plain") {
            Some(Value::Array(lines)) if !lines.is_empty() => Some(normalize_wrapped_text(
                &lines
                    .iter()
                    .map(|v| value_str(Some(v)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
            Some(Value::String(text)) if !text.trim().is_empty() => {
                Some(normalize_wrapped_text(text))
            }
            _ => None,
        })
        .or_else(|| {
            nested(data, "lyrics")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
                .map(normalize_wrapped_text)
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
        "lines",
    ] {
        copy.remove(key);
    }
    normalize_lyrics_data_for_cache(&Value::Object(copy))
}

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
    fn parses_lrc_lines_and_pads_fractions_correctly() {
        let source = json!("[00:12.34] hello\r\nnot a tag\n[01:02.5] world\n[01:10] bare");
        let lines = parse_synced_lyrics_for_romanization(Some(&source));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].time, 12.34);
        assert_eq!(lines[0].source_index, 0);
        // 1-digit fraction .5 is 500 ms (62.5s), matching LRC spec and frontend.
        assert_eq!(lines[1].time, 62.5);
        assert_eq!(lines[1].source_index, 2);
        assert_eq!(lines[2].time, 70.0);
        assert_eq!(lines[2].source_index, 3);
    }

    #[test]
    fn builds_structured_lines_with_words_assists_and_blanks() {
        let data = json!({
            "wordSyncedLyrics": "[00:05.00] <00:05.00> Hello <00:05.50> world\n[00:30.00] <00:30.00> Next",
            "romanizedSyncedLyrics": [{ "time": 5.0, "text": "Haro", "sourceIndex": 0 }],
            "translatedSyncedLyrics": [{ "time": 5.0, "text": "Hi world", "sourceIndex": 0 }]
        });
        let lines = build_structured_lines(&data, 60.0);
        // Leading blank (0ms), line 0 (5000ms), mid blank (10000ms), line 1 (30000ms), trailing blank (35000ms)
        assert_eq!(lines.len(), 5);
        assert!(lines[0].blank && lines[0].t == 0 && lines[0].injected == Some("leading"));
        assert_eq!(lines[1].t, 5000);
        assert_eq!(lines[1].text, "Hello world");
        assert_eq!(lines[1].roma.as_deref(), Some("Haro"));
        assert_eq!(lines[1].tr.as_deref(), Some("Hi world"));
        assert_eq!(lines[1].words.as_ref().unwrap().len(), 2);
        assert!(lines[2].blank && lines[2].t == 10000 && lines[2].injected == Some("mid"));
        assert_eq!(lines[3].t, 30000);
        assert!(lines[4].blank && lines[4].t == 35000 && lines[4].injected == Some("trailing"));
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
    fn normalizes_arrays_to_lrc_using_floor() {
        let data = json!({ "syncedLyrics": [ { "time": 61.999, "text": "a" } ] });
        let normalized = normalize_lyrics_data_for_cache(&data);
        assert_eq!(normalized["syncedLyrics"], json!("[01:01.99] a"));
    }

    #[test]
    fn sanitize_removes_derived_fields() {
        let data = json!({
            "syncedLyrics": "[00:01.00] x",
            "romanizedSyncedLyrics": [1],
            "translatedSyncedLyrics": [2],
            "lines": []
        });
        let sanitized = sanitize_lyrics_cache_data(&data);
        assert_eq!(sanitized, json!({ "syncedLyrics": "[00:01.00] x" }));
    }
}
