//! Image proxy shared by the lyrics servers.
//!
//! Bounded in-memory cache with TTL, single-flight de-duplication, stale
//! fallback when the network fails, and an opt-in private-range guard for the
//! route layer (`is_private_host`).

use std::collections::HashMap;
use std::sync::Arc;

use futures::StreamExt;
use indexmap::IndexMap;
use parking_lot::Mutex;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy)]
pub struct ImageProxyConfig {
    pub cache_ttl_ms: i64,
    pub max_size_bytes: usize,
    pub cache_max_entries: usize,
    pub cache_max_memory_bytes: usize,
    pub cleanup_interval_ms: u64,
    pub block_private_ranges: bool,
}

impl Default for ImageProxyConfig {
    fn default() -> Self {
        Self {
            cache_ttl_ms: 10 * 60 * 1000,
            max_size_bytes: 1024 * 1024,
            cache_max_entries: 20,
            cache_max_memory_bytes: 12 * 1024 * 1024,
            cleanup_interval_ms: 5 * 60 * 1000,
            block_private_ranges: false,
        }
    }
}

fn env_int_or(name: &str, fallback: i64) -> i64 {
    match std::env::var(name) {
        Ok(raw) => lyrics_core::js::js_parse_int(&raw, 10).unwrap_or(fallback),
        Err(_) => fallback,
    }
}

impl ImageProxyConfig {
    pub fn from_env() -> Self {
        let mut config = Self::default();
        config.cache_ttl_ms = env_int_or("IMAGE_CACHE_TTL_MS", config.cache_ttl_ms);
        config.max_size_bytes =
            env_int_or("IMAGE_MAX_SIZE_BYTES", config.max_size_bytes as i64).max(0) as usize;
        config.cache_max_entries =
            env_int_or("IMAGE_CACHE_MAX_ENTRIES", config.cache_max_entries as i64).max(0) as usize;
        config.cache_max_memory_bytes =
            env_int_or("IMAGE_CACHE_MAX_MEMORY_BYTES", config.cache_max_memory_bytes as i64).max(0)
                as usize;
        config.cleanup_interval_ms =
            env_int_or("IMAGE_CACHE_CLEANUP_INTERVAL_MS", config.cleanup_interval_ms as i64).max(0)
                as u64;
        config.block_private_ranges = std::env::var("IMAGE_PROXY_BLOCK_PRIVATE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        config
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ImageResult {
    pub data: Vec<u8>,
    pub content_type: String,
    pub cached: bool,
    pub stale: bool,
}

#[derive(Debug, Clone)]
pub struct ImageError {
    pub message: String,
    pub status: Option<u16>,
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[derive(Clone)]
struct CacheEntry {
    data: Arc<Vec<u8>>,
    content_type: String,
    timestamp: i64,
}

fn now_ms() -> i64 {
    lyrics_core::cache::now_ms()
}

pub struct ImageProxy {
    http: reqwest::Client,
    cache: Mutex<IndexMap<String, CacheEntry>>,
    in_flight: Mutex<HashMap<String, watch::Sender<Option<Result<ImageResult, ImageError>>>>>,
    config: ImageProxyConfig,
}

impl ImageProxy {
    pub fn new(config: ImageProxyConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .unwrap_or_default();
        Self {
            http,
            cache: Mutex::new(IndexMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            config,
        }
    }

    pub fn config(&self) -> &ImageProxyConfig {
        &self.config
    }

    fn prune(&self) {
        let mut cache = self.cache.lock();
        let now = now_ms();
        cache.retain(|_, entry| entry.timestamp != 0 && now - entry.timestamp <= self.config.cache_ttl_ms);

        let mut total_size: usize = cache.values().map(|entry| entry.data.len()).sum();
        if cache.len() > self.config.cache_max_entries
            || total_size > self.config.cache_max_memory_bytes
        {
            let mut entries: Vec<(String, i64, usize)> = cache
                .iter()
                .map(|(url, entry)| (url.clone(), entry.timestamp, entry.data.len()))
                .collect();
            entries.sort_by_key(|(_, timestamp, _)| *timestamp);
            for (url, _, size) in entries {
                if cache.len() as f64 <= self.config.cache_max_entries as f64 * 0.8
                    && total_size as f64 <= self.config.cache_max_memory_bytes as f64 * 0.8
                {
                    break;
                }
                cache.shift_remove(&url);
                total_size = total_size.saturating_sub(size);
            }
        }
    }

    /// Periodic cleanup, mirroring the unref'd `setInterval` in Node.
    pub fn spawn_cleanup(self: &Arc<Self>) {
        if self.config.cleanup_interval_ms == 0 {
            return;
        }
        let proxy = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(
                proxy.config.cleanup_interval_ms,
            ));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                proxy.prune();
            }
        });
    }

    async fn load_image(&self, url: &str, stale: Option<CacheEntry>) -> Result<ImageResult, ImageError> {
        let stale_result = |entry: &CacheEntry| ImageResult {
            data: (*entry.data).clone(),
            content_type: entry.content_type.clone(),
            cached: true,
            stale: true,
        };
        let response = match self
            .http
            .get(url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
            )
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if let Some(entry) = stale.as_ref() {
                    return Ok(stale_result(entry));
                }
                return Err(ImageError {
                    message: error.to_string(),
                    status: error.status().map(|status| status.as_u16()),
                });
            }
        };

        let status = response.status();
        if !status.is_success() {
            if let Some(entry) = stale.as_ref() {
                return Ok(stale_result(entry));
            }
            return Err(ImageError {
                message: format!("Request failed with status code {}", status.as_u16()),
                status: Some(status.as_u16()),
            });
        }

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(ToString::to_string)
            .unwrap_or_else(|| "image/jpeg".to_string());

        let mut data: Vec<u8> = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    if let Some(entry) = stale.as_ref() {
                        return Ok(stale_result(entry));
                    }
                    return Err(ImageError {
                        message: error.to_string(),
                        status: None,
                    });
                }
            };
            if data.len() + chunk.len() > self.config.max_size_bytes {
                if let Some(entry) = stale.as_ref() {
                    return Ok(stale_result(entry));
                }
                return Err(ImageError {
                    message: format!(
                        "Image exceeds max size ({} > {})",
                        data.len() + chunk.len(),
                        self.config.max_size_bytes
                    ),
                    status: None,
                });
            }
            data.extend_from_slice(&chunk);
        }

        let data = Arc::new(data);
        self.cache.lock().insert(
            url.to_string(),
            CacheEntry {
                data: Arc::clone(&data),
                content_type: content_type.clone(),
                timestamp: now_ms(),
            },
        );
        self.prune();
        Ok(ImageResult {
            data: (*data).clone(),
            content_type,
            cached: false,
            stale: false,
        })
    }

    /// `fetchImage(imageUrl)`.
    pub async fn fetch_image(&self, url: &str) -> Result<ImageResult, ImageError> {
        let now = now_ms();
        let cached = self.cache.lock().get(url).cloned();
        if let Some(entry) = &cached {
            if now - entry.timestamp < self.config.cache_ttl_ms {
                return Ok(ImageResult {
                    data: (*entry.data).clone(),
                    content_type: entry.content_type.clone(),
                    cached: true,
                    stale: false,
                });
            }
        }

        let (is_leader, mut receiver) = {
            let mut in_flight = self.in_flight.lock();
            if let Some(sender) = in_flight.get(url) {
                (false, sender.subscribe())
            } else {
                let (sender, receiver) = watch::channel(None);
                in_flight.insert(url.to_string(), sender);
                (true, receiver)
            }
        };
        if !is_leader {
            loop {
                if let Some(result) = receiver.borrow().clone() {
                    return result;
                }
                if receiver.changed().await.is_err() {
                    return Err(ImageError {
                        message: "in-flight image fetch cancelled".into(),
                        status: None,
                    });
                }
            }
        }

        let result = self.load_image(url, cached).await;
        {
            let mut in_flight = self.in_flight.lock();
            if let Some(sender) = in_flight.remove(url) {
                let _ = sender.send(Some(result.clone()));
            }
        }
        result
    }
}

/// Host-level private range block (opt-in), covering the common literal cases.
pub fn is_private_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_lowercase();
    if host == "localhost" || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let ip: Option<std::net::IpAddr> = host.parse().ok();
    match ip {
        Some(std::net::IpAddr::V4(v4)) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        Some(std::net::IpAddr::V6(v6)) => v6.is_loopback() || v6.is_unspecified(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_hosts_are_detected() {
        assert!(is_private_host("localhost"));
        assert!(is_private_host("127.0.0.1"));
        assert!(is_private_host("192.168.1.1"));
        assert!(is_private_host("10.0.0.1"));
        assert!(is_private_host("172.16.0.1"));
        assert!(!is_private_host("example.com"));
        assert!(!is_private_host("8.8.8.8"));
    }
}
