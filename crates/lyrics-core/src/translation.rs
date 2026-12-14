//! Google Translate (unofficial `translate_a/single` endpoint) client and batching.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use regex::Regex;
use serde_json::Value;

use crate::text::{has_chinese, has_japanese, has_korean};

/// `client` ids, tried in order. Google started answering `client=gtx` with
/// HTTP 429 in September 2026. This is not a supported public API, so these
/// can be blocked too; the warning in the log will say so.
const CLIENT_IDS: [&str; 2] = ["dict-chrome-ex", "at"];

/// Result of one request.
struct Translation {
    text: String,
    /// Source language the service detected, e.g. `ja`; empty if not reported.
    language: String,
}

/// Result of translating a batch of lines.
#[derive(Debug, Default)]
pub struct TranslatedLines {
    /// One entry per input line; empty where no translation came back.
    pub lines: Vec<String>,
    /// Source language the service detected for most of the text.
    pub language: String,
    /// A request failed, so the result may be incomplete.
    pub failed: bool,
}

#[derive(Debug)]
enum TranslateError {
    /// Blocked or unreachable: more requests would fail the same way.
    Unavailable(String),
    /// This particular request produced nothing usable.
    BadResponse(String),
}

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
        match self.request(text).await {
            // Unchanged means it was already English.
            Ok(result) if result.text.to_lowercase() != text.trim().to_lowercase() => result.text,
            Ok(_) => String::new(),
            Err(error) => {
                log_failure(&error);
                String::new()
            }
        }
    }

    /// Translates to English and lets the service detect the source language.
    async fn request(&self, text: &str) -> Result<Translation, TranslateError> {
        let normalized = text.trim();
        let url = format!("{}/single", self.base_url.trim_end_matches('/'));
        let mut refused = Vec::new();
        for client_id in CLIENT_IDS {
            let response = self
                .http
                .get(&url)
                .query(&[
                    ("client", client_id),
                    ("sl", "auto"),
                    ("tl", "en"),
                    ("dt", "t"),
                    ("q", normalized),
                ])
                .header("User-Agent", "Mozilla/5.0")
                .send()
                .await
                .map_err(|error| TranslateError::Unavailable(describe(error)))?;
            let status = response.status();
            if status.as_u16() == 429 || status.as_u16() == 403 {
                refused.push(format!("HTTP {} for client={client_id}", status.as_u16()));
                continue;
            }
            if !status.is_success() {
                return Err(TranslateError::BadResponse(format!(
                    "HTTP {} for client={client_id}",
                    status.as_u16()
                )));
            }
            let data = response
                .json::<Value>()
                .await
                .map_err(|error| TranslateError::BadResponse(describe(error)))?;
            let Some(parts) = data.get(0).and_then(|v| v.as_array()) else {
                return Err(TranslateError::BadResponse("unexpected JSON shape".into()));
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
            // `zh-CN` -> `zh`, to match the excluded-language codes.
            let language = data
                .get(2)
                .and_then(|v| v.as_str())
                .and_then(|code| code.split('-').next())
                .unwrap_or("")
                .to_lowercase();
            return Ok(Translation {
                text: translated,
                language,
            });
        }
        Err(TranslateError::Unavailable(refused.join(", ")))
    }

    /// `translateLinesToEnglish(lines)`.
    pub async fn translate_lines_to_english(&self, lines: &[String]) -> TranslatedLines {
        if lines.is_empty() {
            return TranslatedLines::default();
        }
        let marker_for_index = |index: usize| format!("[[LYRICS_LINE_{index:04}]]");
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
        // Set once the service refuses us, so we stop sending requests.
        let unavailable = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        // (language, number of lines) for each chunk.
        let votes = Arc::new(parking_lot::Mutex::new(Vec::<(String, usize)>::new()));

        let translate_chunk = |indices: Vec<usize>| {
            let out = Arc::clone(&out);
            let unavailable = Arc::clone(&unavailable);
            let failed = Arc::clone(&failed);
            let votes = Arc::clone(&votes);
            let lines = lines.to_vec();
            let this = self.clone();
            async move {
                let joined = indices
                    .iter()
                    .map(|&index| format!("{} {}", marker_for_index(index), lines[index]))
                    .collect::<Vec<_>>()
                    .join("\n");
                let translated = match this.request(&joined).await {
                    Ok(translated) => translated,
                    Err(error) => {
                        failed.store(true, Ordering::Relaxed);
                        note_failure(&error, &unavailable);
                        return;
                    }
                };
                if !translated.language.is_empty() {
                    votes.lock().push((translated.language, indices.len()));
                }
                let Some(parts) = split_marked_translation(&translated.text, indices.len()) else {
                    return;
                };
                let mut guard = out.lock();
                for (line_index, text) in parts {
                    if let Some(slot) = guard.get_mut(line_index) {
                        *slot = text.to_string();
                    }
                }
            }
        };

        let next_chunk = Arc::new(AtomicUsize::new(0));
        let workers = (0..2.min(chunks.len())).map(|_| {
            let next_chunk = Arc::clone(&next_chunk);
            let chunks = chunks.clone();
            let translate_chunk = &translate_chunk;
            let unavailable = &unavailable;
            async move {
                loop {
                    let index = next_chunk.fetch_add(1, Ordering::Relaxed);
                    if index >= chunks.len() || unavailable.load(Ordering::Relaxed) {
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
                // Still in CJK: the chunk was detected as another language.
                .filter(|(_, value)| value.is_empty() || is_cjk(value))
                .map(|(index, _)| index)
                .collect()
        };
        // The fallback stays sequential on purpose: the public endpoint
        // rate-limits bursts.
        for line_index in missing {
            if unavailable.load(Ordering::Relaxed) {
                break;
            }
            match self.request(&lines[line_index]).await {
                Ok(translated) => out.lock()[line_index] = translated.text,
                Err(error) => {
                    failed.store(true, Ordering::Relaxed);
                    note_failure(&error, &unavailable);
                }
            }
        }

        let lines = out.lock().clone();
        let language = majority_language(&votes.lock());
        TranslatedLines {
            lines,
            language,
            failed: failed.load(Ordering::Relaxed),
        }
    }
}

fn marker_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[\s*LYRICS_LINE_([0-9]{4})\s*\]\]").expect("valid marker regex"))
}

/// Splits a translated chunk back into `(line index, text)` pairs. `None` when
/// the number of markers no longer matches the number of lines sent.
fn split_marked_translation(translated: &str, expected: usize) -> Option<Vec<(usize, &str)>> {
    let matches: Vec<_> = marker_regex().captures_iter(translated).collect();
    if matches.len() != expected {
        return None;
    }
    let parts = matches.iter().enumerate().filter_map(|(position, captures)| {
        let line_index = captures.get(1)?.as_str().parse().ok()?;
        // Regex offsets are byte offsets on char boundaries.
        let start = captures.get(0)?.end();
        let end = matches
            .get(position + 1)
            .and_then(|next| next.get(0))
            .map_or(translated.len(), |next| next.start());
        Some((line_index, translated[start..end].trim()))
    });
    Some(parts.collect())
}

fn is_cjk(text: &str) -> bool {
    has_japanese(text) || has_korean(text) || has_chinese(text)
}

fn majority_language(votes: &[(String, usize)]) -> String {
    let total = |language: &str| -> usize {
        votes
            .iter()
            .filter(|(voted, _)| voted == language)
            .map(|(_, lines)| lines)
            .sum()
    };
    votes
        .iter()
        .max_by_key(|(language, _)| total(language))
        .map(|(language, _)| language.clone())
        .unwrap_or_default()
}

fn log_failure(error: &TranslateError) {
    let (TranslateError::Unavailable(reason) | TranslateError::BadResponse(reason)) = error;
    crate::log::log_event(
        "warn",
        "TRANSLATE",
        &format!("[TRANSLATE] Google Translate request failed: {reason}"),
    );
}

/// Logs a failure; an `Unavailable` one is logged once and stops the batch.
fn note_failure(error: &TranslateError, unavailable: &AtomicBool) {
    let already_reported = matches!(error, TranslateError::Unavailable(_))
        && unavailable.swap(true, Ordering::Relaxed);
    if !already_reported {
        log_failure(error);
    }
}

/// The error plus its causes (DNS, TLS, ...), without the URL, which would put
/// the lyrics in the log.
fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        message.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    message
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn marker_split_handles_non_ascii_text() {
        let translated = "[[LYRICS_LINE_0000]] I’m here — quietly\n[[LYRICS_LINE_0001]] Café “night”";
        assert_eq!(
            split_marked_translation(translated, 2),
            Some(vec![(0, "I’m here — quietly"), (1, "Café “night”")])
        );
        assert_eq!(split_marked_translation(translated, 3), None);
    }

    const PLAIN: &str = r#"[[["translated"]],null,"ja"]"#;

    /// Answers `body` to the `accepted` client id and 429 to everything else.
    async fn mock(accepted: &'static str, body: &'static str) -> (TranslateClient, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = vec![0u8; 8192];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                counter.fetch_add(1, Ordering::SeqCst);
                let (status, body) = if request.contains(&format!("client={accepted}&")) {
                    ("200 OK", body)
                } else {
                    ("429 Too Many Requests", "<html>Sorry...</html>")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (TranslateClient::new(format!("http://{address}")), hits)
    }

    #[tokio::test]
    async fn falls_back_to_the_next_client_id() {
        let (client, hits) = mock("at", PLAIN).await;
        assert_eq!(client.translate_text_to_english("こんにちは").await, "translated");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn stops_sending_once_every_client_id_is_refused() {
        let (client, hits) = mock("none", PLAIN).await;
        let lines: Vec<String> = (0..11).map(|i| format!("行 {i}")).collect();
        let out = client.translate_lines_to_english(&lines).await;
        assert!(out.failed && out.lines.iter().all(String::is_empty));
        // One chunk, two client ids, no line-by-line retries.
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn english_lines_cost_one_request() {
        let body = r#"[[["[[LYRICS_LINE_0000]] hello\n[[LYRICS_LINE_0001]] goodbye"]],null,"en"]"#;
        let (client, hits) = mock("dict-chrome-ex", body).await;
        let lines = vec!["hello".to_string(), "goodbye".to_string()];
        let out = client.translate_lines_to_english(&lines).await;
        assert_eq!(out.language, "en");
        assert_eq!(out.lines, lines);
        assert!(!out.failed);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
