//! Google Translate (unofficial `translate_a/t` endpoint) client.
//!
//! Each line is its own `q` parameter, so the service detects the language line
//! by line; no local language detector is needed. Lines that one guess per line
//! gets wrong are sent a second time with the source language forced.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use serde_json::Value;

use crate::language::has_strong_non_english_latin_signal;
use crate::text::{has_chinese, has_japanese, has_korean};

/// `client` ids, tried in order. Google started answering `client=gtx` with
/// HTTP 429 in September 2026. This is not a supported public API, so these
/// can be blocked too; the warning in the log will say so.
const CLIENT_IDS: [&str; 2] = ["dict-chrome-ex", "at"];

/// Limits for one request, to keep the GET URL at a safe length.
const BATCH_MAX_LINES: usize = 100;
const BATCH_MAX_ENCODED_BYTES: usize = 5000;

/// One input line after translation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranslatedLine {
    /// The English text; empty when there is nothing to show.
    pub text: String,
    /// Source language detected for this line, e.g. `es`; empty if unknown.
    pub language: String,
}

/// Result of translating a list of lines.
#[derive(Debug, Default)]
pub struct TranslatedLines {
    /// One entry per input line.
    pub lines: Vec<TranslatedLine>,
    /// A request failed, so some lines may be missing.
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
        let mut result = self.translate_lines_to_english(&[text.to_string()]).await;
        result.lines.pop().map(|line| line.text).unwrap_or_default()
    }

    /// `translateLinesToEnglish(lines)`.
    pub async fn translate_lines_to_english(&self, lines: &[String]) -> TranslatedLines {
        let mut result = TranslatedLines {
            lines: vec![TranslatedLine::default(); lines.len()],
            failed: false,
        };
        let all: Vec<usize> = (0..lines.len()).collect();
        self.translate_into(lines, &all, "auto", &mut result).await;
        if !result.failed {
            for (source, indices) in second_pass(lines, &result.lines) {
                self.translate_into(lines, &indices, &source, &mut result)
                    .await;
            }
        }
        result
    }

    /// Translates `lines[indices]` from `source` and stores what comes back.
    async fn translate_into(
        &self,
        lines: &[String],
        indices: &[usize],
        source: &str,
        result: &mut TranslatedLines,
    ) {
        let selected: Vec<String> = indices.iter().map(|&i| lines[i].clone()).collect();
        // Sequential on purpose: the public endpoint rate-limits bursts.
        for batch in batches(&selected) {
            match self.request(&selected[batch.clone()], source).await {
                Ok(translated) => {
                    for (&index, line) in indices[batch].iter().zip(translated) {
                        // A second pass only ever adds translations.
                        if source == "auto" || !line.text.is_empty() {
                            result.lines[index] = line;
                        }
                    }
                }
                Err(error) => {
                    result.failed = true;
                    log_failure(&error);
                    if matches!(error, TranslateError::Unavailable(_)) {
                        break;
                    }
                }
            }
        }
    }

    /// Translates one batch; the answer is in the same order as `lines`.
    /// `source` is a language code or `auto`.
    async fn request(
        &self,
        lines: &[String],
        source: &str,
    ) -> Result<Vec<TranslatedLine>, TranslateError> {
        let url = format!("{}/t", self.base_url.trim_end_matches('/'));
        let mut refused = Vec::new();
        for client_id in CLIENT_IDS {
            let mut query = vec![("client", client_id), ("sl", source), ("tl", "en")];
            query.extend(lines.iter().map(|line| ("q", line.trim())));
            let response = self
                .http
                .get(&url)
                .query(&query)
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
            return parse_response(&data, lines, source).ok_or_else(|| {
                TranslateError::BadResponse(format!("unexpected response for client={client_id}"))
            });
        }
        Err(TranslateError::Unavailable(refused.join(", ")))
    }
}

/// Picks the lines to send again with a forced source language, grouped by that
/// language. Covers a line that mixes languages (the service saw only one) and
/// a kanji-only line in a Japanese song (taken for Chinese).
fn second_pass(lines: &[String], first: &[TranslatedLine]) -> BTreeMap<String, Vec<usize>> {
    let japanese_song = lines.iter().any(|line| has_japanese(line));
    let latin = foreign_latin(lines, first);
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, (line, got)) in lines.iter().zip(first).enumerate() {
        let missed = got.text.is_empty() || is_cjk(&got.text);
        // The script settles the language for Japanese, Korean and Chinese.
        let source = if has_japanese(line) {
            missed.then_some("ja")
        } else if has_korean(line) {
            missed.then_some("ko")
        } else if has_chinese(line) && japanese_song {
            (got.language != "ja").then_some("ja")
        } else if has_chinese(line) {
            missed.then_some("zh-CN")
        } else {
            // Latin script: only if nothing changed and the line looks mixed.
            latin
                .as_ref()
                .filter(|(_, vocabulary)| {
                    got.text.is_empty()
                        && (has_strong_non_english_latin_signal(line)
                            || words(line).any(|word| vocabulary.contains(&word)))
                })
                .map(|(language, _)| language.as_str())
        };
        if let Some(source) = source {
            groups.entry(source.to_string()).or_default().push(index);
        }
    }
    groups
}

/// The song's main foreign Latin-script language, with the words that are its
/// own: in its lines but not in their English translations.
fn foreign_latin(lines: &[String], first: &[TranslatedLine]) -> Option<(String, HashSet<String>)> {
    let foreign: Vec<(&String, &TranslatedLine)> = lines
        .iter()
        .zip(first)
        .filter(|(line, got)| {
            !got.text.is_empty() && !matches!(got.language.as_str(), "" | "en") && !is_cjk(line)
        })
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, got) in &foreign {
        *counts.entry(got.language.as_str()).or_default() += 1;
    }
    // A single line may just be a misread English one.
    let (language, _) = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .max_by_key(|(_, count)| *count)?;
    let mut vocabulary = HashSet::new();
    for (line, got) in foreign.iter().filter(|(_, got)| got.language == language) {
        let english: HashSet<String> = words(&got.text).collect();
        // Short words (`me`, `no`, `a`) are too often English as well.
        vocabulary.extend(
            words(line).filter(|word| word.chars().count() >= 3 && !english.contains(word)),
        );
    }
    Some((language.to_string(), vocabulary))
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

fn is_cjk(text: &str) -> bool {
    has_japanese(text) || has_korean(text) || has_chinese(text)
}

/// The response is `[["translation", "es"], ...]` for `sl=auto`, and
/// `["translation", ...]` when the source is forced.
fn parse_response(data: &Value, sources: &[String], source: &str) -> Option<Vec<TranslatedLine>> {
    let items = data.as_array().filter(|items| items.len() == sources.len())?;
    items
        .iter()
        .zip(sources)
        .map(|(item, original)| {
            let translated = item.as_str().or_else(|| item.get(0)?.as_str())?;
            let translated = unescape_entities(translated.trim());
            let detected = item.get(1).and_then(Value::as_str).unwrap_or("");
            let language = if source == "auto" { detected } else { source };
            // `zh-CN` -> `zh`, to match the excluded-language codes.
            let language = language.split('-').next().unwrap_or("").to_lowercase();
            // English lines come back unchanged, give or take punctuation.
            let unchanged = comparable(&translated) == comparable(original);
            Some(TranslatedLine {
                text: if unchanged { String::new() } else { translated },
                language,
            })
        })
        .collect()
}

fn comparable(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// In case the endpoint HTML-escapes punctuation.
fn unescape_entities(text: &str) -> String {
    text.replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Splits the lines into consecutive ranges that each fit in one request.
fn batches(lines: &[String]) -> Vec<Range<usize>> {
    let mut batches = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (index, line) in lines.iter().enumerate() {
        let length = encoded_len(line) + "&q=".len();
        let full = index - start == BATCH_MAX_LINES || size + length > BATCH_MAX_ENCODED_BYTES;
        if index > start && full {
            batches.push(start..index);
            start = index;
            size = 0;
        }
        size += length;
    }
    if start < lines.len() {
        batches.push(start..lines.len());
    }
    batches
}

/// Length of `text` once it is URL-encoded in a query string.
fn encoded_len(text: &str) -> usize {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"*-._ ".contains(&b) {
                1
            } else {
                3
            }
        })
        .sum()
}

fn log_failure(error: &TranslateError) {
    let (TranslateError::Unavailable(reason) | TranslateError::BadResponse(reason)) = error;
    crate::log::log_event(
        "warn",
        "TRANSLATE",
        &format!("[TRANSLATE] Google Translate request failed: {reason}"),
    );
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers the `accepted` client id with the body listed for the requested
    /// `sl`, and everything else with 429.
    async fn mock(
        accepted: &'static str,
        bodies: &'static [(&'static str, &'static str)],
    ) -> (TranslateClient, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = vec![0u8; 16384];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                counter.fetch_add(1, Ordering::SeqCst);
                let body = bodies
                    .iter()
                    .find(|(source, _)| request.contains(&format!("&sl={source}&")))
                    .filter(|_| request.contains(&format!("client={accepted}&")));
                let (status, body) = match body {
                    Some((_, body)) => ("200 OK", *body),
                    None => ("429 Too Many Requests", "<html>Sorry...</html>"),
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

    fn strings(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    const BILINGUAL: &str =
        r#"[["Baby, hold on","en"],["I love you so much","es"],["I&#39;m here","en"]]"#;

    #[tokio::test]
    async fn each_line_has_its_own_language() {
        let (client, hits) = mock("dict-chrome-ex", &[("auto", BILINGUAL)]).await;
        let lines = strings(&["Baby, hold on", "te quiero mucho", "I'm here"]);
        let out = client.translate_lines_to_english(&lines).await;
        let texts: Vec<&str> = out.lines.iter().map(|l| l.text.as_str()).collect();
        let languages: Vec<&str> = out.lines.iter().map(|l| l.language.as_str()).collect();
        assert_eq!(texts, ["", "I love you so much", ""]);
        assert_eq!(languages, ["en", "es", "en"]);
        assert!(!out.failed);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn falls_back_to_the_next_client_id() {
        let (client, hits) = mock("at", &[("auto", r#"[["hello","ja"]]"#)]).await;
        assert_eq!(client.translate_text_to_english("こんにちは").await, "hello");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn stops_sending_once_every_client_id_is_refused() {
        let (client, hits) = mock("none", &[]).await;
        let lines: Vec<String> = (0..250).map(|i| format!("línea {i}")).collect();
        let out = client.translate_lines_to_english(&lines).await;
        assert!(out.failed && out.lines.iter().all(|l| l.text.is_empty()));
        // One batch, two client ids, then nothing more.
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn mixed_line_is_sent_again_in_the_songs_language() {
        let (client, hits) = mock(
            "dict-chrome-ex",
            &[
                (
                    "auto",
                    r#"[["I love you very much","es"],["I can't anymore","es"],["tell me lo que quiero tonight","en"],["one more time","en"]]"#,
                ),
                ("es", r#"["tell me what I want tonight"]"#),
            ],
        )
        .await;
        let lines = strings(&[
            "te quiero mucho",
            "no puedo más",
            "tell me lo que quiero tonight",
            "one more time",
        ]);
        let out = client.translate_lines_to_english(&lines).await;
        assert_eq!(out.lines[2].text, "tell me what I want tonight");
        assert_eq!(out.lines[2].language, "es");
        assert_eq!(out.lines[3].text, "");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn plain_english_lines_are_not_sent_again() {
        let line = |text: &str, language: &str| TranslatedLine {
            text: text.into(),
            language: language.into(),
        };
        let lines = strings(&["te quiero mucho", "no puedo más", "no way, tell me", "la noche"]);
        let first = [
            line("I love you very much", "es"),
            line("I can't anymore", "es"),
            line("", "en"),
            line("", "en"),
        ];
        assert!(second_pass(&lines, &first).is_empty());
    }

    #[tokio::test]
    async fn kanji_only_line_in_a_japanese_song_is_read_as_japanese() {
        let (client, _) = mock(
            "dict-chrome-ex",
            &[
                ("auto", r#"[["your voice","ja"],["wife","zh-CN"]]"#),
                ("ja", r#"["lover"]"#),
            ],
        )
        .await;
        let out = client
            .translate_lines_to_english(&strings(&["君の声", "恋人"]))
            .await;
        assert_eq!(out.lines[1].text, "lover");
        assert_eq!(out.lines[1].language, "ja");
    }

    #[test]
    fn batches_cover_every_line_within_the_limit() {
        let lines = vec!["君の声が聞こえる夜".to_string(); 60];
        let batches = batches(&lines);
        assert!(batches.len() > 1);
        assert_eq!(batches[0].start, 0);
        assert_eq!(batches.last().unwrap().end, 60);
        assert!(batches.windows(2).all(|pair| pair[0].end == pair[1].start));
        for batch in batches {
            let size: usize = lines[batch].iter().map(|l| encoded_len(l) + 3).sum();
            assert!(size <= BATCH_MAX_ENCODED_BYTES);
        }
    }
}
