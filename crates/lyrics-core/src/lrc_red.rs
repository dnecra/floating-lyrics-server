//! lrc.red search and lyric client.
//!
//! lrc.red exposes a small JSON API:
//! - `GET /search.json?q=...` returns `{ hits, next }`
//! - `GET /s/{isrc}.json` returns track metadata, including `sync`
//!   (`"word"`, `"line"` or `"none"`)
//! - `GET /s/{isrc}.lrc` returns LRC (enhanced LRC when the track is
//!   word-synced)
//!
//! Only timed lyrics are useful here: plain/untimed text is rejected by the
//! pipeline, never cached.

use std::sync::Mutex;

use indexmap::IndexMap;
use serde_json::Value;

use crate::lrclib::form_encode;

const LRC_RED_CACHE_MAX_ENTRIES: usize = 200;
const LRC_RED_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const LRC_RED_REQUEST_TIMEOUT_MS: u64 = 8000;
/// Upper bound for one lookup, retries and queueing included.
const LRC_RED_TOTAL_BUDGET_MS: u64 = 10_000;
const LRC_RED_MAX_ATTEMPTS: usize = 2;
const LRC_RED_RETRY_DELAY_MS: u64 = 350;
const LRC_RED_MAX_RETRY_AFTER_SECS: u64 = 3;
const LRC_RED_MAX_CONCURRENT: usize = 4;
const LRC_RED_USER_AGENT: &str = concat!("lyrics-core/", env!("CARGO_PKG_VERSION"));

/// An ISRC is `CCXXXNNNNNNN`: two country letters, three registrant
/// characters, seven digits.
pub fn is_valid_isrc(isrc: &str) -> bool {
    let bytes = isrc.as_bytes();
    bytes.len() == 12
        && bytes[..2].iter().all(u8::is_ascii_uppercase)
        && bytes[2..5]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes[5..].iter().all(u8::is_ascii_digit)
}

pub struct LrcRedClient {
    http: reqwest::Client,
    base_url: String,
    cache: Mutex<IndexMap<String, (Value, i64)>>,
    permits: tokio::sync::Semaphore,
}

impl LrcRedClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(LRC_RED_REQUEST_TIMEOUT_MS))
            .user_agent(LRC_RED_USER_AGENT)
            .build()
            .unwrap_or_default();
        Self {
            http,
            base_url: base_url.into(),
            cache: Mutex::new(IndexMap::new()),
            permits: tokio::sync::Semaphore::new(LRC_RED_MAX_CONCURRENT),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.base_url.trim_end_matches('/'))
    }

    /// Catalog search. `None` means the lookup failed; `Some(vec![])` means
    /// nothing matched.
    pub async fn search(&self, query: &str) -> Option<Vec<Value>> {
        let url = self.endpoint(&format!("/search.json?q={}", form_encode(query)));
        let body = self.fetch(url).await?;
        let parsed: Value = serde_json::from_str(&body).ok()?;
        match parsed.get("hits") {
            Some(Value::Array(hits)) => Some(hits.clone()),
            None | Some(Value::Null) => Some(Vec::new()),
            _ => Some(Vec::new()),
        }
    }

    /// Track metadata (`sync`, duration, language, ...).
    pub async fn track(&self, isrc: &str) -> Option<Value> {
        if !is_valid_isrc(isrc) {
            return None;
        }
        let body = self
            .fetch(self.endpoint(&format!("/s/{isrc}.json")))
            .await?;
        serde_json::from_str(&body).ok()
    }

    /// Timed lyrics as LRC. Enhanced LRC carries per-word tags.
    pub async fn lyrics(&self, isrc: &str) -> Option<String> {
        if !is_valid_isrc(isrc) {
            return None;
        }
        self.fetch(self.endpoint(&format!("/s/{isrc}.lrc"))).await
    }

    fn cached(&self, url: &str) -> Option<String> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let (data, timestamp) = cache.get(url)?;
        if crate::cache::now_ms() - timestamp >= LRC_RED_CACHE_TTL_MS {
            return None;
        }
        data.as_str().map(str::to_string)
    }

    fn remember(&self, url: String, body: &str) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= LRC_RED_CACHE_MAX_ENTRIES {
            cache.shift_remove_index(0);
        }
        cache.insert(
            url,
            (Value::String(body.to_string()), crate::cache::now_ms()),
        );
    }

    async fn fetch(&self, url: String) -> Option<String> {
        if let Some(body) = self.cached(&url) {
            return Some(body);
        }
        let budget = std::time::Duration::from_millis(LRC_RED_TOTAL_BUDGET_MS);
        let body = tokio::time::timeout(budget, self.fetch_with_retry(&url))
            .await
            .ok()
            .flatten()?;
        self.remember(url, &body);
        Some(body)
    }

    async fn fetch_with_retry(&self, url: &str) -> Option<String> {
        let _permit = self.permits.acquire().await.ok()?;
        for attempt in 0..LRC_RED_MAX_ATTEMPTS {
            let mut delay =
                std::time::Duration::from_millis(LRC_RED_RETRY_DELAY_MS * (attempt as u64 + 1));
            let response = self
                .http
                .get(url)
                .header("Accept", "application/json, text/plain, */*")
                .send()
                .await;
            if let Ok(response) = response {
                let status = response.status().as_u16();
                if status == 404 {
                    return None;
                }
                if status == 429 || status >= 500 {
                    let retry_after = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok());
                    if let Some(seconds) = retry_after {
                        delay = std::time::Duration::from_secs(
                            seconds.min(LRC_RED_MAX_RETRY_AFTER_SECS),
                        );
                    }
                } else if !(200..300).contains(&status) {
                    return None;
                } else if let Ok(body) = response.text().await {
                    return Some(body);
                }
            }
            if attempt + 1 < LRC_RED_MAX_ATTEMPTS {
                tokio::time::sleep(delay).await;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_isrc_shape() {
        assert!(is_valid_isrc("GBAYE9200070"));
        assert!(is_valid_isrc("QZPJ32408613"));
        assert!(!is_valid_isrc("GBAYE920007")); // too short
        assert!(!is_valid_isrc("gbaye9200070")); // lowercase country code
        assert!(!is_valid_isrc("../GBAYE92000")); // path traversal attempt
        assert!(!is_valid_isrc("GB-AYE-9200070")); // separators
    }
}
