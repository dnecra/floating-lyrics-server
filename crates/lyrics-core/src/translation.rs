//! Google Translate (unofficial gtx endpoint) client and batching.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use regex::Regex;
use serde_json::Value;

/// HTTP client + base URL, injectable for tests.
#[derive(Clone)]
pub struct TranslateClient {
    pub http: reqwest::Client,
    pub base_url: String,
}

impl TranslateClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(8000))
            .build()
            .unwrap_or_default();
        Self {
            http,
            base_url: base_url.into(),
        }
    }

    /// `translateTextToEnglish(text)`.
    pub async fn translate_text_to_english(&self, text: &str) -> String {
        let normalized = text.trim();
        if normalized.is_empty() {
            return String::new();
        }
        let url = format!("{}/single", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .get(url)
            .query(&[
                ("client", "gtx"),
                ("sl", "auto"),
                ("tl", "en"),
                ("dt", "t"),
                ("q", normalized),
            ])
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await;
        let Ok(response) = response else {
            return String::new();
        };
        let Ok(data) = response.json::<Value>().await else {
            return String::new();
        };
        let Some(parts) = data.get(0).and_then(|v| v.as_array()) else {
            return String::new();
        };
        let translated = parts
            .iter()
            .map(|part| {
                part.as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            })
            .collect::<String>()
            .trim()
            .to_string();
        if translated.is_empty() || translated.to_lowercase() == normalized.to_lowercase() {
            return String::new();
        }
        translated
    }

    /// `translateLinesToEnglish(lines)`.
    pub async fn translate_lines_to_english(&self, lines: &[String]) -> Vec<String> {
        if lines.is_empty() {
            return Vec::new();
        }
        let marker_for_index = |index: usize| format!("[[LYRICS_LINE_{index:04}]]");
        let marker_regex = marker_regex();
        const CHUNK_MAX_CHARS: usize = 1200;

        let mut chunks: Vec<Vec<usize>> = Vec::new();
        let mut current: Vec<usize> = Vec::new();
        let mut current_length = 0usize;
        for (index, line) in lines.iter().enumerate() {
            let entry_length = marker_for_index(index).len() + utf16_len(line) + 2;
            if !current.is_empty() && current_length + entry_length > CHUNK_MAX_CHARS {
                chunks.push(std::mem::take(&mut current));
                current_length = 0;
            }
            current.push(index);
            current_length += entry_length;
        }
        if !current.is_empty() {
            chunks.push(current);
        }

        let out = Arc::new(parking_lot::Mutex::new(vec![String::new(); lines.len()]));

        let translate_chunk = |indices: Vec<usize>| {
            let out = Arc::clone(&out);
            let lines = lines.to_vec();
            let this = self.clone();
            async move {
                let joined = indices
                    .iter()
                    .map(|&index| format!("{} {}", marker_for_index(index), lines[index]))
                    .collect::<Vec<_>>()
                    .join("\n");
                let translated = this.translate_text_to_english(&joined).await;
                if translated.is_empty() {
                    return false;
                }
                let matches: Vec<_> = marker_regex.captures_iter(&translated).collect();
                if matches.len() != indices.len() {
                    return false;
                }
                {
                    let mut guard = out.lock();
                    for (match_index, captures) in matches.iter().enumerate() {
                        let line_index: usize = captures
                            .get(1)
                            .and_then(|m| m.as_str().parse().ok())
                            .unwrap_or(usize::MAX);
                        if line_index >= guard.len() {
                            continue;
                        }
                        let start = captures.get(0).map(|m| m.end()).unwrap_or(0);
                        let end = matches
                            .get(match_index + 1)
                            .and_then(|m| m.get(0))
                            .map(|m| m.start())
                            .unwrap_or(translated.len());
                        guard[line_index] = utf16_slice(&translated, start, end).trim().to_string();
                    }
                }
                indices
                    .iter()
                    .all(|&index| !out.lock()[index].is_empty())
            }
        };

        let next_chunk = Arc::new(AtomicUsize::new(0));
        let workers = (0..2.min(chunks.len())).map(|_| {
            let next_chunk = Arc::clone(&next_chunk);
            let chunks = chunks.clone();
            let translate_chunk = &translate_chunk;
            async move {
                loop {
                    let index = next_chunk.fetch_add(1, Ordering::Relaxed);
                    if index >= chunks.len() {
                        break;
                    }
                    translate_chunk(chunks[index].clone()).await;
                }
            }
        });
        futures::future::join_all(workers).await;

        let missing: Vec<usize> = {
            let guard = out.lock();
            guard
                .iter()
                .enumerate()
                .filter(|(_, value)| value.is_empty())
                .map(|(index, _)| index)
                .collect()
        };
        // The fallback stays sequential on purpose: the public endpoint
        // rate-limits bursts.
        for line_index in missing {
            let translated = self.translate_text_to_english(&lines[line_index]).await;
            out.lock()[line_index] = translated;
        }

        let result = out.lock().clone();
        result
    }
}

fn marker_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[\s*LYRICS_LINE_([0-9]{4})\s*\]\]").expect("valid marker regex"))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `String.prototype.slice(start, end)` with UTF-16 indices.
fn utf16_slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = start.min(units.len());
    let end = end.min(units.len()).max(start);
    String::from_utf16_lossy(&units[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_slice_matches_js() {
        assert_eq!(utf16_slice("a😀b", 1, 3), "😀");
        assert_eq!(utf16_slice("abc", 1, 2), "b");
    }
}
