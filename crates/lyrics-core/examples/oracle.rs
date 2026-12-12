//! Line-oriented oracle for the Node parity harness.
//!
//! Reads `{"fn": "...", "args": [...]}` per line on stdin and writes the
//! matching Rust result as JSON per line. Used by `tools/parity/oracle.js`.

use std::io::{BufRead, Write};

use lyrics_core::js;
use lyrics_core::js::{js_parse_float, js_parse_int};
use lyrics_core::lrc::{
    normalize_lyrics_data_for_cache, parse_synced_lyrics_for_romanization, sanitize_lyrics_cache_data,
};
use lyrics_core::matching::{
    compute_title_match_score, filter_lyrics_results, get_lyrics_provider,
    is_lyrics_candidate_usable, normalize_title_for_comparison,
    normalize_title_for_lyrics_fallback, select_best_match,
};
use lyrics_core::text::{jaro_winkler, normalize_excluded_language_codes};
use serde_json::Value;

fn string_arg(args: &Value, index: usize) -> String {
    args.get(index)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(case) = serde_json::from_str::<Value>(trimmed) else {
            writeln!(stdout, "null").ok();
            continue;
        };
        let name = case.get("fn").and_then(|v| v.as_str()).unwrap_or("");
        let args = case.get("args").cloned().unwrap_or(Value::Array(vec![]));
        let result: Value = match name {
            "jw" => serde_json::json!(jaro_winkler(
                &string_arg(&args, 0),
                &string_arg(&args, 1)
            )),
            "lrc" => parse_synced_lyrics_for_romanization(args.get(0))
                .into_iter()
                .map(|line| {
                    serde_json::json!({
                        "time": line.time,
                        "text": line.text,
                        "isEmpty": line.is_empty,
                        "sourceIndex": line.source_index,
                    })
                })
                .collect::<Vec<_>>()
                .into(),
                "norm" => normalize_lyrics_data_for_cache(&args[0]),
            "sanitize" => sanitize_lyrics_cache_data(&args[0]),
            "titlenorm" => serde_json::json!(normalize_title_for_comparison(&string_arg(&args, 0))),
            "titlescore" => serde_json::json!(compute_title_match_score(
                &string_arg(&args, 0),
                &string_arg(&args, 1)
            )),
            "filter" => {
                let results = args[0].as_array().cloned().unwrap_or_default();
                let duration = args
                    .get(3)
                    .map(lyrics_core::js::js_number)
                    .unwrap_or(0.0);
                serde_json::to_value(filter_lyrics_results(
                    &results,
                    &string_arg(&args, 1),
                    &string_arg(&args, 2),
                    duration,
                ))
                .unwrap_or(Value::Null)
            }
            "select" => {
                let candidates = args[0].as_array().cloned().unwrap_or_default();
                let duration = args
                    .get(1)
                    .map(lyrics_core::js::js_number)
                    .unwrap_or(0.0);
                select_best_match(&candidates, duration)
                    .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null)
            }
            "fallbacktitle" => {
                serde_json::json!(normalize_title_for_lyrics_fallback(&string_arg(&args, 0)))
            }
            "candkey" => {
                // Match JSON.stringify: integral durations print without .0.
                let provider = get_lyrics_provider(&[Some(&args[0])]);
                let artist = args[0]
                    .get("artistName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                let title = args[0]
                    .get("trackName")
                    .or_else(|| args[0].get("name"))
                    .or_else(|| args[0].get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                let duration = js::js_number_to_json(
                    args[0].get("duration").map(js::js_number).unwrap_or(0.0),
                );
                let synced = args[0].get("syncedLyrics").map(js::js_truthy).unwrap_or(false)
                    || args[0].get("syncLyrics").map(js::js_truthy).unwrap_or(false);
                let plain = args[0].get("plainLyrics").map(js::js_truthy).unwrap_or(false);
                Value::String(
                    serde_json::json!([provider, artist, title, duration, synced, plain])
                        .to_string(),
                )
            }
            "usable" => {
                let duration = args
                    .get(1)
                    .map(lyrics_core::js::js_number)
                    .unwrap_or(0.0);
                serde_json::json!(is_lyrics_candidate_usable(&args[0], duration))
            }
            "provider" => {
                let values: Vec<Option<&Value>> = args
                    .get(0)
                    .and_then(|v| v.as_array())
                    .map(|items| items.iter().map(Some).collect())
                    .unwrap_or_default();
                serde_json::json!(get_lyrics_provider(&values))
            }
            "exclusions" => serde_json::to_value(normalize_excluded_language_codes(args.get(0)))
                .unwrap_or(Value::Null),
            "parsefloat" => serde_json::json!(js_parse_float(&string_arg(&args, 0))),
            "parseint" => {
                let radix = args.get(1).and_then(|v| v.as_u64()).unwrap_or(10) as u32;
                serde_json::json!(js_parse_int(&string_arg(&args, 0), radix))
            }
            _ => Value::Null,
        };
        writeln!(stdout, "{}", serde_json::to_string(&result).unwrap_or("null".into())).ok();
    }
}
