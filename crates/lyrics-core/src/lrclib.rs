//! LRCLIB search client with the same short-lived cache as the Node server.

use std::sync::Mutex;

use indexmap::IndexMap;
use serde_json::Value;

const LRCLIB_SEARCH_CACHE_MAX_ENTRIES: usize = 200;
const LRCLIB_SEARCH_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const LRCLIB_REQUEST_TIMEOUT_MS: u64 = 8000;
const LRCLIB_MAX_ATTEMPTS: usize = 2;
const LRCLIB_RETRY_DELAY_MS: u64 = 350;

pub struct LrclibClient {
    http: reqwest::Client,
    base_url: String,
    cache: Mutex<IndexMap<String, (Value, i64)>>,
}

impl LrclibClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(LRCLIB_REQUEST_TIMEOUT_MS))
            .build()
            .unwrap_or_default();
        Self {
            http,
            base_url: base_url.into(),
            cache: Mutex::new(IndexMap::new()),
        }
    }

    fn build_url(&self, title: &str, artist: &str, album: &str) -> String {
        let mut query = format!(
            "artist_name={}&track_name={}",
            form_encode(artist),
            form_encode(title)
        );
        if !album.is_empty() {
            query.push_str(&format!("&album_name={}", form_encode(album)));
        }
        format!("{}/api/search?{query}", self.base_url.trim_end_matches('/'))
    }

    /// `searchLRCLib(searchTitle, searchArtist, album)`.
    pub async fn search(&self, title: &str, artist: &str, album: &str) -> Option<Vec<Value>> {
        let url = self.build_url(title, artist, album);
        {
            let cache = self.cache.lock().unwrap();
            if let Some((data, timestamp)) = cache.get(&url) {
                if crate::cache::now_ms() - timestamp < LRCLIB_SEARCH_CACHE_TTL_MS {
                    return data.as_array().cloned();
                }
            }
        }

        for attempt in 0..LRCLIB_MAX_ATTEMPTS {
            let response = self
                .http
                .get(&url)
                .header("Accept", "application/json")
                .send()
                .await;
            match response {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let is_transient = status == 429 || status >= 500;
                    if is_transient {
                        if attempt + 1 < LRCLIB_MAX_ATTEMPTS {
                            tokio::time::sleep(std::time::Duration::from_millis(
                                LRCLIB_RETRY_DELAY_MS * (attempt as u64 + 1),
                            ))
                            .await;
                            continue;
                        }
                        return None;
                    }
                    if !(200..300).contains(&status) {
                        return None;
                    }
                    let data: Value = response.json().await.ok()?;
                    let array = data.as_array().cloned();
                    if let Some(ref array) = array {
                        let mut cache = self.cache.lock().unwrap();
                        if cache.len() >= LRCLIB_SEARCH_CACHE_MAX_ENTRIES {
                            if let Some(first) = cache.keys().next().cloned() {
                                cache.shift_remove(&first);
                            }
                        }
                        cache.insert(url.clone(), (Value::Array(array.clone()), crate::cache::now_ms()));
                    }
                    return array;
                }
                Err(_) => {
                    if attempt + 1 < LRCLIB_MAX_ATTEMPTS {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            LRCLIB_RETRY_DELAY_MS * (attempt as u64 + 1),
                        ))
                        .await;
                        continue;
                    }
                    return None;
                }
            }
        }
        None
    }
}

/// `URLSearchParams` / `application/x-www-form-urlencoded` encoding.
pub fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_encoding_matches_url_search_params() {
        assert_eq!(form_encode("a b"), "a+b");
        assert_eq!(form_encode("ü&="), "%C3%BC%26%3D");
        assert_eq!(form_encode("a*b-c._"), "a*b-c._");
    }
}
