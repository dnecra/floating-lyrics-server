//! Port of `lib/musixmatch.js`: token/cookie session, retries, circuit
//! breaker, result cache and matching.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use indexmap::IndexMap;
use parking_lot::Mutex;
use regex::Regex;
use reqwest::header::HeaderMap;
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::track_match::{self, TrackQuery};

pub const MUSIXMATCH_DEFAULT_COOKIE_NAME: &str = "x-mxm-user-id";
pub const MUSIXMATCH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// How long to leave Musixmatch alone once it serves placeholder data.
const BLOCKED_COOLDOWN_MS: i64 = 30 * 60 * 1000;

/// Upper bound for one lookup: token, both attempts and retries.
const TOTAL_BUDGET_MS: u64 = 10_000;

/// Adds word-synced lyrics to a provider result when available.
fn with_word_synced(mut found: Value, word_synced: Option<String>) -> Value {
    if let (Some(word), Some(object)) = (word_synced, found.as_object_mut()) {
        object.insert("wordSyncedLyrics".into(), Value::String(word));
    }
    found
}

/// Refused clients get a `200` with an all-zero token instead of an error.
fn is_placeholder_token(token: &str) -> bool {
    let mut chars = token.chars();
    let first = chars.next();
    token.len() > 8 && chars.all(|c| Some(c) == first)
}

/// Filler text served to refused clients in place of real lyrics.
fn is_decoy_lyrics(lyrics: &str) -> bool {
    lyrics.to_lowercase().contains("wob gopini den")
}

fn read_number(value: Option<String>, fallback: f64, min: f64) -> f64 {
    match value {
        Some(raw) => {
            let parsed: f64 = raw.trim().parse().unwrap_or(f64::NAN);
            if !parsed.is_finite() || parsed < min {
                fallback
            } else {
                parsed
            }
        }
        None => fallback,
    }
}

#[derive(Debug, Clone)]
pub struct MusixmatchOptions {
    pub base_url: String,
    pub app_id: String,
    pub token_ttl_ms: i64,
    pub request_timeout_ms: u64,
    pub max_attempts: usize,
    pub retry_base_delay_ms: f64,
    pub result_cache_ttl_ms: i64,
    pub negative_cache_ttl_ms: i64,
    pub cache_max_entries: usize,
    pub circuit_failure_threshold: u32,
    pub circuit_cooldown_ms: i64,
    pub duration_tolerance_seconds: f64,
}

impl Default for MusixmatchOptions {
    fn default() -> Self {
        Self {
            base_url: "https://apic-desktop.musixmatch.com/ws/1.1/".into(),
            app_id: "web-desktop-app-v1.0".into(),
            token_ttl_ms: 5 * 60 * 1000,
            request_timeout_ms: 8_000,
            max_attempts: 2,
            retry_base_delay_ms: 400.0,
            result_cache_ttl_ms: 10 * 60 * 1000,
            negative_cache_ttl_ms: 20_000,
            cache_max_entries: 200,
            circuit_failure_threshold: 4,
            circuit_cooldown_ms: 30_000,
            duration_tolerance_seconds: 25.0,
        }
    }
}

impl MusixmatchOptions {
    pub fn from_env() -> Self {
        let mut options = Self::default();
        if let Ok(base) = std::env::var("MUSIXMATCH_BASE_URL") {
            if !base.trim().is_empty() {
                options.base_url = base;
            }
        }
        let env = |name: &str| std::env::var(name).ok();
        options.token_ttl_ms =
            read_number(env("MUSIXMATCH_TOKEN_TTL_MS"), options.token_ttl_ms as f64, 30_000.0) as i64;
        options.request_timeout_ms =
            read_number(env("MUSIXMATCH_REQUEST_TIMEOUT_MS"), options.request_timeout_ms as f64, 1_000.0)
                as u64;
        options.max_attempts = read_number(env("MUSIXMATCH_MAX_ATTEMPTS"), 2.0, 1.0).floor() as usize;
        options.retry_base_delay_ms =
            read_number(env("MUSIXMATCH_RETRY_BASE_DELAY_MS"), options.retry_base_delay_ms, 0.0);
        options.result_cache_ttl_ms = read_number(
            env("MUSIXMATCH_RESULT_CACHE_TTL_MS"),
            options.result_cache_ttl_ms as f64,
            0.0,
        ) as i64;
        options.negative_cache_ttl_ms = read_number(
            env("MUSIXMATCH_NEGATIVE_CACHE_TTL_MS"),
            options.negative_cache_ttl_ms as f64,
            0.0,
        ) as i64;
        options.cache_max_entries =
            read_number(env("MUSIXMATCH_CACHE_MAX_ENTRIES"), 200.0, 1.0).floor() as usize;
        options.circuit_failure_threshold =
            read_number(env("MUSIXMATCH_CIRCUIT_FAILURE_THRESHOLD"), 4.0, 1.0).floor() as u32;
        options.circuit_cooldown_ms = read_number(
            env("MUSIXMATCH_CIRCUIT_COOLDOWN_MS"),
            options.circuit_cooldown_ms as f64,
            0.0,
        ) as i64;
        options.duration_tolerance_seconds = read_number(
            env("MUSIXMATCH_DURATION_TOLERANCE_SECONDS"),
            options.duration_tolerance_seconds,
            0.0,
        );
        options
    }
}

#[derive(Default)]
struct Session {
    token: String,
    expires_at: i64,
}

#[derive(Default)]
struct Circuit {
    consecutive_failures: u32,
    open_until: i64,
}

struct CachedResult {
    value: Option<Value>,
    timestamp: i64,
    ttl: i64,
}

struct ApiRequest {
    url: String,
    params: Vec<(String, String)>,
    extra_headers: Vec<(String, String)>,
}

pub struct MusixmatchClient {
    http: reqwest::Client,
    options: MusixmatchOptions,
    cookies: Mutex<IndexMap<String, String>>,
    session: tokio::sync::Mutex<Session>,
    token_refresh: tokio::sync::Mutex<()>,
    result_cache: Mutex<IndexMap<String, CachedResult>>,
    in_flight: tokio::sync::Mutex<HashMap<String, Arc<OnceCell<Option<Value>>>>>,
    circuit: Mutex<Circuit>,
    blocked_until: AtomicI64,
}

impl MusixmatchClient {
    pub fn new(options: MusixmatchOptions) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(options.request_timeout_ms))
            .build()
            .unwrap_or_default();
        Self {
            http,
            options,
            cookies: Mutex::new(IndexMap::new()),
            session: tokio::sync::Mutex::new(Session::default()),
            token_refresh: tokio::sync::Mutex::new(()),
            result_cache: Mutex::new(IndexMap::new()),
            in_flight: tokio::sync::Mutex::new(HashMap::new()),
            circuit: Mutex::new(Circuit::default()),
            blocked_until: AtomicI64::new(0),
        }
    }

    fn serialize_cookie_header(&self) -> String {
        let jar = self.cookies.lock();
        if jar.is_empty() {
            return format!("{MUSIXMATCH_DEFAULT_COOKIE_NAME}=");
        }
        jar.iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn update_cookies(&self, headers: &HeaderMap) {
        let mut jar = self.cookies.lock();
        for raw in headers.get_all(reqwest::header::SET_COOKIE).iter() {
            let Ok(line) = raw.to_str() else { continue };
            let mut parts = line.split(';');
            let pair = parts.next().unwrap_or("");
            let Some(separator) = pair.find('=') else {
                continue;
            };
            if separator == 0 {
                continue;
            }
            let name = pair[..separator].trim().to_string();
            let value = pair[separator + 1..].trim().to_string();
            if name.is_empty() {
                continue;
            }
            let attributes = parts.collect::<Vec<_>>().join(";").to_lowercase();
            let expired = value.is_empty()
                || max_age_zero().is_match(&attributes)
                || attributes.contains("expires=thu, 01 jan 1970");
            if expired {
                jar.shift_remove(&name);
            } else {
                jar.insert(name, value);
            }
        }
    }

    fn build_headers(&self) -> Vec<(String, String)> {
        vec![
            ("Accept".into(), "application/json".into()),
            ("Authority".into(), "apic-desktop.musixmatch.com".into()),
            ("Cookie".into(), self.serialize_cookie_header()),
            ("User-Agent".into(), MUSIXMATCH_USER_AGENT.into()),
        ]
    }

    fn get_retry_after_ms(headers: Option<&HeaderMap>) -> Option<i64> {
        let raw = headers?.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
        if let Ok(seconds) = raw.trim().parse::<f64>() {
            if seconds.is_finite() && seconds >= 0.0 {
                return Some((seconds * 1000.0) as i64);
            }
        }
        if let Ok(date) = httpdate::parse_http_date(raw.trim()) {
            let date_ms = date
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            return Some((date_ms - crate::cache::now_ms()).max(0));
        }
        None
    }

    fn get_backoff_ms(&self, attempt: usize, headers: Option<&HeaderMap>) -> u64 {
        if let Some(retry_after) = Self::get_retry_after_ms(headers) {
            return retry_after.min(15_000) as u64;
        }
        let exponential = self.options.retry_base_delay_ms * 2f64.powi(attempt as i32);
        let jitter = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
            % 250) as u64;
        (exponential.min(5_000.0) as u64) + jitter
    }

    async fn request_with_retry(&self, request: ApiRequest) -> Result<reqwest::Response, reqwest::Error> {
        let mut last_error: Option<reqwest::Error> = None;
        for attempt in 0..self.options.max_attempts {
            let mut builder = self
                .http
                .get(&request.url)
                .query(&request.params)
                .timeout(std::time::Duration::from_millis(self.options.request_timeout_ms));
            for (name, value) in &request.extra_headers {
                builder = builder.header(name, value);
            }
            match builder.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let should_retry = status == 429 || status >= 500;
                    if !should_retry || attempt + 1 >= self.options.max_attempts {
                        return Ok(response);
                    }
                    let delay = self.get_backoff_ms(attempt, Some(response.headers()));
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                Err(error) => {
                    let retryable =
                        error.is_connect() || error.is_timeout() || error.is_request();
                    if !retryable || attempt + 1 >= self.options.max_attempts {
                        return Err(error);
                    }
                    let delay = self.get_backoff_ms(attempt, None);
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.expect("at least one attempt"))
    }

    fn record_failure(&self, reason: &str) {
        let mut circuit = self.circuit.lock();
        circuit.consecutive_failures += 1;
        if self.options.circuit_cooldown_ms > 0
            && circuit.consecutive_failures >= self.options.circuit_failure_threshold
        {
            circuit.open_until = crate::cache::now_ms() + self.options.circuit_cooldown_ms;
            crate::log::log_once(
                "MUSIXMATCH",
                &format!(
                    "Temporarily backing off for {}s after {} failures ({reason})",
                    (self.options.circuit_cooldown_ms as f64 / 1000.0).round(),
                    circuit.consecutive_failures
                ),
            );
        }
    }

    fn record_success(&self) {
        let mut circuit = self.circuit.lock();
        circuit.consecutive_failures = 0;
        circuit.open_until = 0;
    }

    fn is_circuit_open(&self) -> bool {
        self.circuit.lock().open_until > crate::cache::now_ms()
    }

    fn block(&self, reason: &str) {
        let until = crate::cache::now_ms() + BLOCKED_COOLDOWN_MS;
        self.blocked_until.store(until, Ordering::Relaxed);
        crate::log::log_once(
            "MUSIXMATCH",
            &format!("Access refused ({reason}); provider paused for 30 minutes"),
        );
    }

    fn is_blocked(&self) -> bool {
        self.blocked_until.load(Ordering::Relaxed) > crate::cache::now_ms()
    }

    async fn request_user_token(&self) -> String {
        for attempt in 0..self.options.max_attempts {
            let request = ApiRequest {
                url: format!("{}token.get", self.options.base_url),
                params: vec![("app_id".into(), self.options.app_id.clone())],
                extra_headers: self.build_headers(),
            };
            let Ok(response) = self.request_with_retry(request).await else {
                return String::new();
            };
            self.update_cookies(response.headers());
            let status = response.status().as_u16();
            let data: Value = response.json().await.unwrap_or(Value::Null);
            let body_status = data
                .pointer("/message/header/status_code")
                .map(crate::js::js_number)
                .unwrap_or(f64::NAN);
            let token = data
                .pointer("/message/body/user_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if is_placeholder_token(&token) {
                self.block("placeholder token");
                return String::new();
            }
            let valid = (200..300).contains(&status)
                && (!body_status.is_finite() || body_status == 200.0)
                && !token.is_empty();
            if valid {
                let mut session = self.session.lock().await;
                session.token = token.clone();
                session.expires_at = crate::cache::now_ms() + self.options.token_ttl_ms;
                return token;
            }
            let retryable_body = body_status == 401.0
                || body_status == 429.0
                || body_status >= 500.0;
            if retryable_body && attempt + 1 < self.options.max_attempts {
                let delay = self.get_backoff_ms(attempt, None);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                continue;
            }
            crate::log::log_once(
                "MUSIXMATCH",
                &format!(
                    "Token request failed (HTTP {status}{})",
                    if body_status.is_finite() {
                        format!(", status {body_status}")
                    } else {
                        String::new()
                    }
                ),
            );
            return String::new();
        }
        String::new()
    }

    async fn get_user_token(&self, force: bool) -> String {
        if !force {
            let session = self.session.lock().await;
            if !session.token.is_empty() && session.expires_at > crate::cache::now_ms() {
                return session.token.clone();
            }
        }
        // Serialise refreshes without holding the session lock across I/O
        // (request_user_token stores the new token itself).
        let _refresh_guard = self.token_refresh.lock().await;
        {
            let mut session = self.session.lock().await;
            if force {
                session.token.clear();
                session.expires_at = 0;
            } else if !session.token.is_empty() && session.expires_at > crate::cache::now_ms() {
                return session.token.clone();
            }
        }
        self.request_user_token().await
    }

    fn fetch_api<'a>(
        &'a self,
        endpoint: &'a str,
        params: Vec<(String, String)>,
        retry_on_auth: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Value>> + Send + 'a>> {
        Box::pin(async move {
            if self.is_circuit_open() || self.is_blocked() {
                return None;
            }
            let token = self.get_user_token(false).await;
            if token.is_empty() {
                self.record_failure("no token");
                return None;
            }
            let mut all_params = vec![
                ("app_id".to_string(), self.options.app_id.clone()),
                ("format".to_string(), "json".to_string()),
                ("usertoken".to_string(), token),
            ];
            all_params.extend(params.iter().cloned());
            let request = ApiRequest {
                url: format!("{}{endpoint}", self.options.base_url),
                params: all_params,
                extra_headers: self.build_headers(),
            };
            let response = match self.request_with_retry(request).await {
                Ok(response) => response,
                Err(error) => {
                    self.record_failure(&error.to_string());
                    crate::log::log_once(
                        "MUSIXMATCH",
                        &format!("Request error ({endpoint}): {error}"),
                    );
                    return None;
                }
            };
            self.update_cookies(response.headers());
            let status = response.status().as_u16();
            let data: Value = response.json().await.unwrap_or(Value::Null);
            let body_status = data
                .pointer("/message/header/status_code")
                .map(crate::js::js_number)
                .unwrap_or(f64::NAN);
            let auth_failed =
                status == 401 || status == 403 || body_status == 401.0 || body_status == 403.0;
            if auth_failed {
                {
                    let mut session = self.session.lock().await;
                    session.token.clear();
                    session.expires_at = 0;
                }
                if retry_on_auth {
                    crate::log::log_once("MUSIXMATCH", "Token rejected; refreshing and retrying once");
                    return self.fetch_api(endpoint, params, false).await;
                }
                self.record_failure("auth rejected");
                return None;
            }
            if !(200..300).contains(&status) {
                self.record_failure(&format!("HTTP {status}"));
                return None;
            }
            if body_status.is_finite() && body_status != 200.0 {
                if body_status == 404.0 {
                    self.record_success();
                    return Some(data);
                }
                self.record_failure(&format!("API status {body_status}"));
                crate::log::log_once(
                    "MUSIXMATCH",
                    &format!("API returned status {body_status} ({endpoint})"),
                );
                return None;
            }
            self.record_success();
            Some(data)
        })
    }

    async fn fetch_macro_subtitles(&self, params: Vec<(String, String)>) -> Option<Value> {
        let mut all = params;
        all.push(("namespace".into(), "lyrics_richsynched".into()));
        all.push(("subtitle_format".into(), "lrc".into()));
        self.fetch_api("macro.subtitles.get", all, true).await
    }

    fn build_query_key(query: &MusixmatchQuery) -> String {
        [
            query.artist.clone(),
            query.title.clone(),
            query.album.clone(),
            format!("{}", query.duration.round()),
        ]
        .iter()
        .map(|value| value.trim().to_lowercase())
        .collect::<Vec<_>>()
        .join("|")
    }

    fn read_result_cache(&self, key: &str) -> Option<Option<Value>> {
        let mut cache = self.result_cache.lock();
        let entry = cache.get(key)?;
        if crate::cache::now_ms() - entry.timestamp > entry.ttl {
            cache.shift_remove(key);
            return None;
        }
        Some(entry.value.clone())
    }

    fn write_result_cache(&self, key: String, value: Option<Value>) {
        let ttl = if value.is_some() {
            self.options.result_cache_ttl_ms
        } else {
            self.options.negative_cache_ttl_ms
        };
        if ttl <= 0 {
            return;
        }
        let mut cache = self.result_cache.lock();
        if cache.len() >= self.options.cache_max_entries {
            if let Some(oldest) = cache.keys().next().cloned() {
                cache.shift_remove(&oldest);
            }
        }
        cache.insert(
            key,
            CachedResult {
                value,
                timestamp: crate::cache::now_ms(),
                ttl,
            },
        );
    }

    async fn fetch_uncached(&self, query: MusixmatchQuery) -> Option<Value> {
        if self.is_circuit_open() || self.is_blocked() {
            return None;
        }
        let wanted = TrackQuery::new(&query.artist, &query.title, &query.album, query.duration);
        let (artist, title) = wanted.primary();
        let base_params = vec![
            ("q_track".to_string(), title.to_string()),
            ("q_artist".to_string(), artist.to_string()),
        ];
        let mut attempts: Vec<Vec<(String, String)>> = Vec::new();
        if !query.album.is_empty() || query.duration > 0.0 {
            let mut params = base_params.clone();
            if !query.album.is_empty() {
                params.push(("q_album".into(), query.album.clone()));
            }
            if query.duration > 0.0 {
                params.push(("q_duration".into(), format!("{}", query.duration.round())));
            }
            attempts.push(params);
        }
        attempts.push(base_params);

        // Plain text is kept while the next attempt looks for synced lyrics.
        let mut plain_only: Option<Value> = None;
        for params in attempts {
            let Some(payload) = self.fetch_macro_subtitles(params).await else {
                continue;
            };
            let Some(macro_calls) = payload.pointer("/message/body/macro_calls") else {
                continue;
            };
            if !macro_calls.is_object() {
                continue;
            }
            let track = macro_calls
                .pointer("/matcher.track.get/message/body/track")
                .cloned()
                .unwrap_or(Value::Null);
            let subtitle_body = macro_calls
                .pointer("/track.subtitles.get/message/body/subtitle_list/0/subtitle/subtitle_body")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let lyrics_body = macro_calls
                .pointer("/track.lyrics.get/message/body/lyrics/lyrics_body")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if is_decoy_lyrics(subtitle_body) || is_decoy_lyrics(lyrics_body) {
                self.block("decoy lyrics");
                return None;
            }
            if !self.is_usable_track(&track, &wanted) {
                continue;
            }
            let delta = wanted.duration_delta(Self::track_length(&track));
            let duration_ok = delta.map_or(true, |d| d <= track_match::SYNC_TOLERANCE_SECS);
            // Musixmatch can return enhanced LRC with per-word timestamps.
            // Keep that as wordSyncedLyrics and use the line-level form as the
            // regular synced fallback.
            let (word_synced, line_level) = crate::lrc::split_word_synced_lrc(subtitle_body);
            let synced = if duration_ok && track_match::has_timestamps(&line_level) {
                line_level
            } else {
                String::new()
            };
            let word_synced = if duration_ok { word_synced } else { None };
            let plain_lyrics = sanitize_plain_lyrics(lyrics_body);
            if synced.is_empty() && plain_lyrics.is_empty() && word_synced.is_none() {
                continue;
            }
            let track_name = track.get("track_name").and_then(|v| v.as_str()).unwrap_or(title);
            let artist_name = track.get("artist_name").and_then(|v| v.as_str()).unwrap_or(artist);
            let found = with_word_synced(
                serde_json::json!({
                    "provider": "musixmatch",
                    "syncedLyrics": synced,
                    "plainLyrics": plain_lyrics,
                    "matchedCandidate": format!("{track_name} - {artist_name}"),
                }),
                word_synced,
            );
            let has_synced = found.get("syncedLyrics").map(crate::js::js_truthy).unwrap_or(false);
            let has_word_synced = found
                .get("wordSyncedLyrics")
                .map(crate::js::js_truthy)
                .unwrap_or(false);
            if has_synced || has_word_synced {
                return Some(found);
            }
            plain_only.get_or_insert(found);
        }
        if plain_only.is_none() {
            crate::log::log_once(
                "MUSIXMATCH",
                &format!("No usable match for \"{title}\" by \"{artist}\""),
            );
        }
        plain_only
    }

    /// `fetchMusixmatchLyrics(query)`.
    pub async fn fetch_lyrics(&self, query: MusixmatchQuery) -> Option<Value> {
        if self.is_blocked() {
            return None;
        }
        let key = Self::build_query_key(&query);
        if let Some(cached) = self.read_result_cache(&key) {
            return cached;
        }
        let cell = {
            let mut in_flight = self.in_flight.lock().await;
            in_flight
                .entry(key.clone())
                .or_insert_with(|| Arc::new(OnceCell::new()))
                .clone()
        };
        let value = cell
            .get_or_init(|| async {
                let budget = std::time::Duration::from_millis(TOTAL_BUDGET_MS);
                let result = tokio::time::timeout(budget, self.fetch_uncached(query.clone()))
                    .await
                    .unwrap_or_else(|_| {
                        // Counts towards the breaker, or a hanging host never trips it.
                        self.record_failure("time budget exceeded");
                        None
                    });
                self.write_result_cache(key.clone(), result.clone());
                result
            })
            .await
            .clone();
        self.in_flight.lock().await.remove(&key);
        value
    }

    fn track_length(track: &Value) -> f64 {
        track
            .get("track_length")
            .or_else(|| track.get("commontrack_track_length"))
            .map(crate::js::js_number)
            .unwrap_or(0.0)
    }

    fn is_usable_track(&self, track: &Value, wanted: &TrackQuery) -> bool {
        if track.get("track_id").map(crate::js::js_number).unwrap_or(0.0) == 115264642.0 {
            return false;
        }
        let flag = |key: &str| track.get(key).map(crate::js::js_truthy).unwrap_or(false);
        if flag("restricted") || flag("instrumental") {
            return false;
        }
        let text = |key: &str| track.get(key).and_then(|v| v.as_str()).unwrap_or("");
        // Same title and artist rules as LRCLIB; duration is checked below.
        let candidate = serde_json::json!({
            "trackName": text("track_name"),
            "artistName": text("artist_name"),
            "duration": Self::track_length(track),
            "plainLyrics": "-",
        });
        if track_match::score(wanted, &candidate).is_none() {
            return false;
        }
        wanted
            .duration_delta(Self::track_length(track))
            .map_or(true, |d| d <= self.options.duration_tolerance_seconds)
    }
}

#[derive(Debug, Clone)]
pub struct MusixmatchQuery {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub duration: f64,
}

fn max_age_zero() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"max-age\s*=\s*0(?:\D|$)").expect("valid max-age regex"))
}

/// `normalizeText(value)`.
pub fn normalize_text(value: &str) -> String {
    track_match::normalize(&track_match::bare_title(value))
}

/// `sanitizePlainLyrics(lyrics)`.
pub fn sanitize_plain_lyrics(lyrics: &str) -> String {
    let normalized = crate::lrc::normalize_line_breaks(lyrics);
    let disclaimer = "******* This Lyrics is NOT for Commercial use *******";
    let trimmed = normalized
        .find(disclaimer)
        .map(|index| &normalized[..index])
        .unwrap_or(&normalized);
    let collapsed = collapse_blank_lines(trimmed);
    collapsed.trim().to_string()
}

fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut consecutive_newlines = 0usize;
    for c in text.chars() {
        if c == '\n' {
            consecutive_newlines += 1;
            if consecutive_newlines <= 2 {
                out.push(c);
            }
        } else {
            consecutive_newlines = 0;
            out.push(c);
        }
    }
    out
}

fn names_match(artist: (&str, &str), title: (&str, &str)) -> bool {
    let wanted = TrackQuery::new(artist.0, title.0, "", 0.0);
    let candidate = serde_json::json!({
        "trackName": title.1, "artistName": artist.1, "plainLyrics": "-",
    });
    track_match::score(&wanted, &candidate).is_some()
}

/// `isArtistMatch(requestArtist, candidateArtist)`.
pub fn is_artist_match(request: &str, candidate: &str) -> bool {
    !request.trim().is_empty() && names_match((request, candidate), ("x", "x"))
}

/// `isTitleMatch(requestTitle, candidateTitle)`.
pub fn is_title_match(request: &str, candidate: &str) -> bool {
    names_match(("x", "x"), (request, candidate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn spawn_mxm_mock() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = vec![0u8; 8192];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let (body, cookie) = if path.starts_with("/token.get") {
                    (
                        json!({"message": {"header": {"status_code": 200}, "body": {"user_token": "tok"}}}),
                        Some("x-mxm-user-id=abc; Path=/"),
                    )
                } else if path.starts_with("/macro.subtitles.get") {
                    (
                        json!({"message": {"header": {"status_code": 200}, "body": {"macro_calls": {
                            "matcher.track.get": {"message": {"body": {"track": {
                                "track_id": 1, "artist_name": "Artist", "track_name": "Song", "track_length": 200
                            }}}},
                            "track.subtitles.get": {"message": {"body": {"subtitle_list": [
                                {"subtitle": {"subtitle_body": "[00:01.00] hi"}}
                            ]}}},
                            "track.lyrics.get": {"message": {"body": {"lyrics": {"lyrics_body": "hi"}}}}
                        }}}}),
                        None,
                    )
                } else {
                    (json!(null), None)
                };
                let body = body.to_string();
                let mut response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                if let Some(cookie) = cookie {
                    response.push_str(&format!("Set-Cookie: {cookie}\r\n"));
                }
                response.push_str("\r\n");
                response.push_str(&body);
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        format!("http://{address}/")
    }

    #[tokio::test]
    async fn fetch_lyrics_with_token_and_subtitles() {
        let base = spawn_mxm_mock().await;
        let client = MusixmatchClient::new(MusixmatchOptions {
            base_url: base,
            ..Default::default()
        });
        let result = client
            .fetch_lyrics(MusixmatchQuery {
                artist: "Artist".into(),
                title: "Song".into(),
                album: String::new(),
                duration: 200.0,
            })
            .await
            .expect("musixmatch result");
        assert_eq!(result["provider"], json!("musixmatch"));
        assert_eq!(result["syncedLyrics"], json!("[00:01.00] hi"));
        assert_eq!(result["plainLyrics"], json!("hi"));
    }

    #[test]
    fn normalize_text_strips_qualifiers_but_not_bare_words() {
        assert_eq!(normalize_text("Song (Remastered) - Live"), "song");
        assert_eq!(normalize_text("Song feat. Someone"), "song");
        assert_eq!(normalize_text("Live Forever"), "live forever");
        assert_eq!(normalize_text("Hello, World!"), "hello world");
    }

    #[test]
    fn artist_and_title_matching() {
        assert!(is_artist_match("The Beatles", "Beatles"));
        assert!(is_title_match("Help!", "Help"));
        assert!(!is_artist_match("", "X"));
    }

    #[test]
    fn cjk_titles_survive_normalization() {
        assert_eq!(normalize_text("夜に駆ける"), "夜に駆ける");
        assert!(is_artist_match("夜に駆ける", "夜に駆ける"));
        // Pure-ASCII artists still match.
        assert!(is_artist_match("YOASOBI", "YOASOBI"));
    }

    #[test]
    fn sanitizes_plain_lyrics() {
        let text = "a\n\n\n\nb\n******* This Lyrics is NOT for Commercial use *******\ntrailer";
        assert_eq!(sanitize_plain_lyrics(text), "a\n\nb");
    }

    #[test]
    fn keeps_word_synced_lyrics() {
        let found = with_word_synced(
            json!({"syncedLyrics": "[00:01.00] hi"}),
            Some("[00:01.00] <00:01.00> hi".to_string()),
        );
        assert_eq!(found["wordSyncedLyrics"], json!("[00:01.00] <00:01.00> hi"));

        let found = with_word_synced(json!({"syncedLyrics": "x"}), None);
        assert!(found.get("wordSyncedLyrics").is_none());
    }
}
