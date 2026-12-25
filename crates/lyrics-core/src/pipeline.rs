//! The lyrics fetch pipeline: parallel provider lookup, non-blocking NLP,
//! canonical structured lines, and Option A streaming translation over `/ws`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::future::join_all;
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use tokio::sync::watch;

use crate::cache::{lyrics_cache_entry, LyricsCache, RomanizationCache, TranslationCache};
use crate::language::{
    get_translation_language_meta, select_translatable_lines, TranslationLanguageMeta,
};
use crate::lrc::{
    attach_structured_lines, has_timed_lines, normalize_lyrics_data_for_cache,
    parse_synced_lyrics_for_romanization, split_word_synced_lrc, SyncedLine,
};
use crate::lrc_red::LrcRedClient;
use crate::lrclib::LrclibClient;
use crate::matching::{
    build_lyrics_candidate_key, build_lyrics_data_from_candidate, filter_lyrics_results,
    get_lyrics_provider, has_synced_lyrics, is_lyrics_candidate_usable, lyric_sync,
    lyrics_text_fingerprint, normalize_title_for_lyrics_fallback, select_best_match,
    with_lyrics_provider, LyricSync,
};
use crate::romanization::{
    attach_romanization_payload, build_romanized_lyrics_data, is_romanizable_lyrics_data,
    Romanizer,
};
use crate::text::{value_f64, value_present};
use crate::translation::{TranslateClient, TranslatedLine};

pub type Broadcast = Arc<dyn Fn(Value) + Send + Sync>;

/// How many lrc.red search hits get their LRC downloaded per query.
const LRC_RED_MAX_LOOKUPS: usize = 4;

#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub excluded_languages: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FetchLyricsResult {
    pub success: bool,
    pub data: Option<Value>,
    pub cached: bool,
    pub fallback: bool,
    pub provider: String,
    pub error: Option<String>,
}

impl FetchLyricsResult {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("success".into(), Value::Bool(self.success));
        if self.success {
            map.insert("data".into(), self.data.clone().unwrap_or(Value::Null));
            map.insert("cached".into(), Value::Bool(self.cached));
            map.insert("provider".into(), Value::String(self.provider.clone()));
            if self.fallback {
                map.insert("fallback".into(), Value::Bool(true));
            }
        } else {
            map.insert(
                "error".into(),
                Value::String(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "No lyrics found".to_string()),
                ),
            );
        }
        Value::Object(map)
    }
}

#[derive(Debug, Clone, Default)]
pub struct CandidateResult {
    pub success: bool,
    pub data: Option<Value>,
    pub provider: String,
    pub matched_candidate: Option<String>,
    pub candidate_offset: usize,
    pub total_candidates: usize,
    pub error: Option<String>,
}

impl CandidateResult {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if self.success {
            map.insert("success".into(), Value::Bool(true));
            map.insert("data".into(), self.data.clone().unwrap_or(Value::Null));
            map.insert("cached".into(), Value::Bool(false));
            map.insert("provider".into(), Value::String(self.provider.clone()));
            map.insert(
                "matchedCandidate".into(),
                self.matched_candidate
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            );
            map.insert("candidateOffset".into(), self.candidate_offset.into());
            map.insert("totalCandidates".into(), self.total_candidates.into());
        } else {
            map.insert("success".into(), Value::Bool(false));
            map.insert(
                "error".into(),
                Value::String(
                    self.error
                        .clone()
                        .unwrap_or_else(|| "No alternate lyrics found".to_string()),
                ),
            );
            map.insert("candidateOffset".into(), self.candidate_offset.into());
            map.insert("totalCandidates".into(), self.total_candidates.into());
        }
        Value::Object(map)
    }
}

/// Shares one in-flight computation per key, returning the same result to all waiters.
struct SingleFlight {
    entries: Mutex<HashMap<String, watch::Sender<Option<Option<Value>>>>>,
}

impl SingleFlight {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn acquire(&self, key: &str) -> (bool, watch::Receiver<Option<Option<Value>>>) {
        let mut entries = self.entries.lock();
        if let Some(sender) = entries.get(key) {
            return (false, sender.subscribe());
        }
        let (sender, receiver) = watch::channel(None);
        entries.insert(key.to_string(), sender);
        (true, receiver)
    }

    fn complete(&self, key: &str, value: Option<Value>) {
        let mut entries = self.entries.lock();
        if let Some(sender) = entries.remove(key) {
            let _ = sender.send(Some(value));
        }
    }

    async fn wait(mut receiver: watch::Receiver<Option<Option<Value>>>) -> Option<Value> {
        loop {
            if let Some(value) = receiver.borrow().clone() {
                return value;
            }
            if receiver.changed().await.is_err() {
                return None;
            }
        }
    }
}

struct BroadcastContext {
    video_id: String,
    artist: String,
    title: String,
    provider: String,
    matched_candidate: Option<String>,
    candidate_offset: Option<usize>,
    total_candidates: Option<usize>,
    duration: f64,
    cache_generation: u64,
    broadcast: Broadcast,
}

pub struct Pipeline {
    pub romanizer: Arc<dyn Romanizer>,
    /// Primary lyrics provider.
    pub lrc_red: LrcRedClient,
    /// Fallback provider.
    pub lrclib: LrclibClient,
    pub translate: TranslateClient,
    pub lyrics_cache: Arc<LyricsCache>,
    pub romanization_cache: Arc<RomanizationCache>,
    pub translation_cache: Arc<TranslationCache>,
    lyrics_flight: SingleFlight,
    translation_flight: SingleFlight,
}

impl Pipeline {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        romanizer: Arc<dyn Romanizer>,
        lrc_red: LrcRedClient,
        lrclib: LrclibClient,
        translate: TranslateClient,
        lyrics_cache: Arc<LyricsCache>,
        romanization_cache: Arc<RomanizationCache>,
        translation_cache: Arc<TranslationCache>,
    ) -> Self {
        Self {
            romanizer,
            lrc_red,
            lrclib,
            translate,
            lyrics_cache,
            romanization_cache,
            translation_cache,
            lyrics_flight: SingleFlight::new(),
            translation_flight: SingleFlight::new(),
        }
    }

    // ----- romanization -------------------------------------------------

    fn source_hash(data: &Value) -> String {
        let normalized = normalize_lyrics_data_for_cache(data);
        let synced = normalized
            .get("syncedLyrics")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let plain = normalized
            .get("plainLyrics")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mut hasher = Sha1::new();
        hasher.update(synced.as_bytes());
        hasher.update(b"\n");
        hasher.update(plain.as_bytes());
        format!("{:x}", hasher.finalize())
    }

    async fn resolve_romanization_payload(&self, video_id: &str, data: &Value) -> Value {
        if !is_romanizable_lyrics_data(data) {
            crate::log::log_debug("ROMANIZE", &format!("Skipped {video_id}: no romanizable text"));
            return json!({});
        }
        let hash = Self::source_hash(data);
        if let Some(cached) = self.romanization_cache.get(video_id).await {
            let cached_hash = cached.get("sourceHash").and_then(|v| v.as_str());
            let valid = cached_hash.map(|h| h == hash).unwrap_or(true);
            if valid {
                if let Some(data) = cached.get("data").filter(|d| d.is_object()) {
                    let lines = lrc_line_count(data.get("syncedLyrics"));
                    crate::log::log_event(
                        "info",
                        "ROMANIZE",
                        &format!("Cache hit for {video_id} ({lines} lines, 0 ms)"),
                    );
                    return data.clone();
                }
            }
        }
        let started = std::time::Instant::now();
        let romanizer = Arc::clone(&self.romanizer);
        let input = data.clone();
        let payload = tokio::task::spawn_blocking(move || {
            build_romanized_lyrics_data(romanizer.as_ref(), &input)
        })
        .await
        .unwrap_or_else(|_| json!({}));
        let elapsed = started.elapsed().as_millis();
        let lines = lrc_line_count(payload.get("syncedLyrics"));
        if payload.as_object().is_some_and(|o| !o.is_empty()) {
            self.romanization_cache
                .set(video_id, &payload, Some(&hash))
                .await;
            crate::log::log_event(
                "info",
                "ROMANIZE",
                &format!("Romanized {lines} lines for {video_id} in {elapsed} ms"),
            );
        } else {
            crate::log::log_event(
                "info",
                "ROMANIZE",
                &format!("Nothing to romanize for {video_id} ({elapsed} ms)"),
            );
        }
        payload
    }

    pub async fn attach_romanization(&self, video_id: &str, data: &Value) -> Value {
        let payload = self.resolve_romanization_payload(video_id, data).await;
        attach_romanization_payload(data, &payload)
    }

    // ----- translation --------------------------------------------------

    async fn translation_meta_async(
        &self,
        data: &Value,
        excluded: &[String],
    ) -> TranslationLanguageMeta {
        let romanizer = Arc::clone(&self.romanizer);
        let input = data.clone();
        let excluded_owned = excluded.to_vec();
        tokio::task::spawn_blocking(move || {
            get_translation_language_meta(romanizer.as_ref(), &input, &excluded_owned)
        })
        .await
        .unwrap_or_else(|_| TranslationLanguageMeta {
            detected_language: String::new(),
            detection_counts: Vec::new(),
            eligible_line_count: 0,
            is_likely_non_english: false,
            excluded_languages: excluded.to_vec(),
            is_excluded: false,
            force_translate: false,
        })
    }

    async fn cached_translation_payload(&self, video_id: &str, data: &Value) -> Option<Value> {
        let hash = Self::source_hash(data);
        let cached = self.translation_cache.get(video_id).await?;
        let cached_hash = cached.get("sourceHash").and_then(|v| v.as_str());
        if cached_hash.is_some_and(|h| h != hash) {
            return None;
        }
        let payload = cached.get("data")?;
        let stale = payload.get("detectedLanguage").is_some()
            && payload.get("revision") != Some(&json!(TRANSLATION_REVISION));
        if payload.is_object() && !stale {
            let lines = translated_line_count(payload);
            crate::log::log_event(
                "info",
                "TRANSLATE",
                &format!("Cache hit for {video_id} ({lines} lines, 0 ms)"),
            );
            return Some(payload.clone());
        }
        None
    }

    async fn build_translated_lyrics_data(&self, data: &Value) -> Value {
        let normalized = normalize_lyrics_data_for_cache(data);
        let synced_source = data
            .get("syncLyrics")
            .filter(|v| value_present(Some(v)))
            .or_else(|| data.get("syncedLyrics").filter(|v| value_present(Some(v))))
            .or_else(|| data.get("synced").filter(|v| value_present(Some(v))))
            .or_else(|| normalized.get("syncedLyrics"));
        let synced_lines = parse_synced_lyrics_for_romanization(synced_source);
        if synced_lines.is_empty() {
            return json!({});
        }

        let romanizer = Arc::clone(&self.romanizer);
        let texts_for_detect: Vec<String> = synced_lines.iter().map(|l| l.text.clone()).collect();
        let keep = tokio::task::spawn_blocking(move || {
            select_translatable_lines(romanizer.as_ref(), &texts_for_detect)
        })
        .await
        .unwrap_or_default();

        let eligible: Vec<&SyncedLine> = synced_lines
            .iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(line, _)| line)
            .collect();
        if eligible.is_empty() {
            return json!({
                "translatedSyncedLyrics": [],
                "detectedLanguage": "en",
                "failed": false,
                "revision": TRANSLATION_REVISION,
            });
        }
        let texts: Vec<String> = eligible.iter().map(|line| line.text.clone()).collect();
        let result = self.translate.translate_lines_to_english(&texts).await;
        let mut translated_synced = Vec::new();
        for (index, line) in eligible.iter().enumerate() {
            let Some(translated) = result.lines.get(index).filter(|t| !t.text.is_empty()) else {
                continue;
            };
            if translated.language == "en" {
                continue;
            }
            translated_synced.push(json!({
                "time": line.time,
                "text": translated.text,
                "sourceIndex": line.source_index,
            }));
        }
        json!({
            "translatedSyncedLyrics": translated_synced,
            "detectedLanguage": song_language(&result.lines),
            "failed": result.failed,
            "revision": TRANSLATION_REVISION,
        })
    }

    async fn resolve_translation_payload(&self, video_id: &str, data: &Value) -> Value {
        if let Some(cached) = self.cached_translation_payload(video_id, data).await {
            return cached;
        }
        let hash = Self::source_hash(data);
        let (is_first, receiver) = self.translation_flight.acquire(video_id);
        if !is_first {
            crate::log::log_debug("TRANSLATE", &format!("Waiting for in-progress translation: {video_id}"));
            return SingleFlight::wait(receiver).await.unwrap_or_else(|| json!({}));
        }
        let started = std::time::Instant::now();
        let payload = self.build_translated_lyrics_data(data).await;
        let elapsed = started.elapsed().as_millis();
        let lines = translated_line_count(&payload);
        let failed = payload.get("failed") == Some(&Value::Bool(true));
        let language = match payload.get("detectedLanguage").and_then(|v| v.as_str()) {
            Some(language) if !language.is_empty() => language,
            _ => "unknown",
        };
        if !failed && payload.get("detectedLanguage").is_some() {
            self.translation_cache
                .set(video_id, &payload, Some(&hash))
                .await;
        }
        let message = if lines > 0 {
            format!("Translated {lines} lines from {language} for {video_id} in {elapsed} ms")
        } else if failed {
            format!("No translation produced for {video_id} ({elapsed} ms)")
        } else {
            format!("Nothing to translate for {video_id} (detected {language}, {elapsed} ms)")
        };
        crate::log::log_event("info", "TRANSLATE", &message);
        self.translation_flight.complete(video_id, Some(payload.clone()));
        payload
    }

    fn apply_translation_payload(
        video_id: &str,
        data: &Value,
        payload: &Value,
        mut meta: TranslationLanguageMeta,
        duration: f64,
    ) -> Value {
        if let Some(language) = payload
            .get("detectedLanguage")
            .and_then(|v| v.as_str())
            .filter(|language| !language.is_empty())
        {
            meta.set_detected_language(language);
        }
        let mut object = data.as_object().cloned().unwrap_or_default();
        object.insert("translationLanguage".into(), meta.to_json());
        if meta.is_excluded && !meta.force_translate {
            crate::log::log_event(
                "info",
                "TRANSLATE",
                &format!("Skipped {video_id}: language {} is excluded", meta.detected_language),
            );
            object.insert("translationState".into(), json!("excluded"));
            return attach_structured_lines(Value::Object(object), duration);
        }
        let translated = payload
            .get("translatedSyncedLyrics")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty());
        let state = match translated {
            Some(lines) => {
                object.insert("translatedSyncedLyrics".into(), Value::Array(lines.clone()));
                "ready"
            }
            None if payload.get("failed") == Some(&Value::Bool(true)) => "pending",
            None => "skipped",
        };
        object.insert("translationState".into(), json!(state));
        attach_structured_lines(Value::Object(object), duration)
    }

    /// Attaches translation: uses cached translation immediately when available;
    /// on a cache miss with a live WebSocket broadcast (Option A), returns
    /// immediately with `translationState: "pending"` and streams the finished
    /// translation over the existing `/ws` connection.
    async fn attach_translation_or_stream(
        self: &Arc<Self>,
        video_id: &str,
        data: &Value,
        duration: f64,
        options: &FetchOptions,
        stream_ctx: Option<BroadcastContext>,
    ) -> Value {
        if let Some(cached) = self.cached_translation_payload(video_id, data).await {
            let meta = self
                .translation_meta_async(data, &options.excluded_languages)
                .await;
            return Self::apply_translation_payload(video_id, data, &cached, meta, duration);
        }

        // Option A: return synced + romanized lyrics immediately and push translation on existing /ws.
        if let Some(ctx) = stream_ctx {
            let pipeline = Arc::clone(self);
            let base = data.clone();
            let excluded = options.excluded_languages.clone();
            tokio::spawn(async move {
                let (meta, payload) = futures::join!(
                    pipeline.translation_meta_async(&base, &excluded),
                    pipeline.resolve_translation_payload(&ctx.video_id, &base),
                );
                // Guard against candidate swaps that happened while translation was in flight.
                if pipeline.lyrics_cache.generation(&ctx.video_id) != ctx.cache_generation {
                    return;
                }
                let updated = Self::apply_translation_payload(
                    &ctx.video_id,
                    &base,
                    &payload,
                    meta,
                    ctx.duration,
                );
                if updated.get("translationState") == Some(&json!("ready")) {
                    let mut msg = Map::new();
                    msg.insert("videoId".into(), json!(ctx.video_id));
                    msg.insert("artist".into(), json!(ctx.artist));
                    msg.insert("title".into(), json!(ctx.title));
                    msg.insert("provider".into(), json!(ctx.provider));
                    msg.insert("matchedCandidate".into(), json!(ctx.matched_candidate));
                    if let Some(offset) = ctx.candidate_offset {
                        msg.insert("candidateOffset".into(), json!(offset));
                    }
                    if let Some(total) = ctx.total_candidates {
                        msg.insert("totalCandidates".into(), json!(total));
                    }
                    msg.insert("lyrics".into(), updated);
                    (ctx.broadcast)(json!({ "type": "lyrics_updated", "data": Value::Object(msg) }));
                }
            });

            let mut immediate = data.as_object().cloned().unwrap_or_default();
            immediate.insert("translationState".into(), json!("pending"));
            return attach_structured_lines(Value::Object(immediate), duration);
        }

        // Synchronous fallback when no WS broadcast channel is provided.
        let (meta, payload) = futures::join!(
            self.translation_meta_async(data, &options.excluded_languages),
            self.resolve_translation_payload(video_id, data),
        );
        Self::apply_translation_payload(video_id, data, &payload, meta, duration)
    }

    // ----- LRCLIB search ------------------------------------------------

    async fn find_lyrics_in_search_pass(
        &self,
        artist_candidates: &[String],
        search_title: &str,
        album: &str,
        duration: f64,
        matched_suffix: &str,
    ) -> Option<(Value, String)> {
        let futures = artist_candidates.iter().map(|candidate| async move {
            let results = self.lrclib.search(search_title, candidate, album).await?;
            if results.is_empty() {
                return None;
            }
            let filtered = filter_lyrics_results(&results, candidate, search_title, duration);
            if filtered.is_empty() {
                return None;
            }
            let best_match = select_best_match(&filtered, duration)?;
            let has_synced = lyric_sync(&best_match).is_synced();
            let best_duration = value_f64(best_match.get("duration")).unwrap_or(0.0);
            if !has_synced && duration > 0.0 && (best_duration - duration).abs() > 15.0 {
                return None;
            }
            if !has_synced && !value_present(best_match.get("plainLyrics")) {
                return None;
            }
            Some((best_match, format!("{candidate}{matched_suffix}")))
        });
        join_all(futures).await.into_iter().flatten().next()
    }

    // ----- lrc.red search ------------------------------------------------

    /// All timed lrc.red candidates for one artist/title query. Untimed/plain
    /// text is dropped; enhanced LRC is split into word + line sync.
    async fn lrc_red_candidates_for_artist(
        &self,
        artist: &str,
        title: &str,
        duration: f64,
    ) -> Vec<Value> {
        let query = format!("{title} {artist}");
        let safe_query = [lrc_red_search_safe(title), lrc_red_search_safe(artist)]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut hits = self.lrc_red.search(&query).await.unwrap_or_default();
        if hits.is_empty() && safe_query != query {
            hits = self.lrc_red.search(&safe_query).await.unwrap_or_default();
        }
        if hits.is_empty() {
            return Vec::new();
        }
        let mapped: Vec<Value> = hits
            .iter()
            .map(|hit| {
                json!({
                    "provider": "lrc.red",
                    "trackName": hit.get("title").cloned().unwrap_or(Value::Null),
                    "artistName": hit.get("artist").cloned().unwrap_or(Value::Null),
                    "albumName": hit.get("album").cloned().unwrap_or(Value::Null),
                    "duration": hit.get("duration").cloned().unwrap_or(Value::Null),
                    "isrc": hit.get("isrc").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let filtered = filter_lyrics_results(&mapped, artist, title, duration);
        let lookups = filtered
            .into_iter()
            .take(LRC_RED_MAX_LOOKUPS)
            .map(|hit| async move {
                let isrc = hit.get("isrc").and_then(|value| value.as_str())?.to_string();
                let text = self.lrc_red.lyrics(&isrc).await?;
                let (word_sync, line_sync) = split_word_synced_lrc(&text);
                if !has_timed_lines(&line_sync) {
                    return None;
                }
                let mut object = hit.as_object().cloned()?;
                object.insert("syncedLyrics".into(), Value::String(line_sync));
                if let Some(word_sync) = word_sync {
                    object.insert("wordSyncedLyrics".into(), Value::String(word_sync));
                }
                let candidate = Value::Object(object);
                if !is_lyrics_candidate_usable(&candidate, duration) {
                    return None;
                }
                Some(candidate)
            });
        join_all(lookups).await.into_iter().flatten().collect()
    }

    /// Best timed lrc.red match across all artist candidates in parallel.
    async fn find_lrc_red_candidate(
        &self,
        artist_candidates: &[String],
        title: &str,
        duration: f64,
    ) -> Option<(Value, String)> {
        let futures = artist_candidates.iter().map(|artist| async move {
            let candidates = self
                .lrc_red_candidates_for_artist(artist, title, duration)
                .await;
            select_best_match(&candidates, duration).map(|best| (best, artist.clone()))
        });
        let mut matches: Vec<(Value, String)> =
            join_all(futures).await.into_iter().flatten().collect();
        matches.sort_by_key(|(item, _)| lyric_sync(item));
        matches.into_iter().next()
    }

    // ----- public API ---------------------------------------------------

    pub async fn fetch_lyrics(
        self: &Arc<Self>,
        video_id: &str,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
        broadcast: Option<&Broadcast>,
        options: &FetchOptions,
    ) -> FetchLyricsResult {
        let mut cached = self.lyrics_cache.memory_get(video_id);
        if cached.is_none() {
            cached = self.lyrics_cache.load(video_id).await;
        }
        if let Some(entry) = cached {
            let data = entry.get("data").cloned().unwrap_or(Value::Null);
            if has_synced_lyrics(&data) {
                let cached_provider = get_lyrics_provider(&[
                    Some(&entry.get("provider").cloned().unwrap_or(Value::Null)),
                    Some(&data),
                ]);
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!(
                        "[PROVIDER] Using {cached_provider} ({}) lyrics from cache for videoId: {video_id}",
                        sync_label(lyric_sync(&data))
                    ),
                );
                let romanized = self.attach_romanization(video_id, &data).await;
                let stream_ctx = broadcast.map(|b| BroadcastContext {
                    video_id: video_id.to_string(),
                    artist: artist.to_string(),
                    title: title.to_string(),
                    provider: cached_provider.clone(),
                    matched_candidate: entry
                        .get("matchedCandidate")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    candidate_offset: None,
                    total_candidates: None,
                    duration,
                    cache_generation: self.lyrics_cache.generation(video_id),
                    broadcast: Arc::clone(b),
                });
                let response_data = self
                    .attach_translation_or_stream(
                        video_id,
                        &romanized,
                        duration,
                        options,
                        stream_ctx,
                    )
                    .await;
                return FetchLyricsResult {
                    success: true,
                    data: Some(response_data),
                    cached: true,
                    provider: cached_provider,
                    ..Default::default()
                };
            }
            if value_present(data.get("plainLyrics")) {
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!("Plain-only cache for videoId: {video_id}, attempting fresh fetch"),
                );
            }
        }

        let (is_first, receiver) = self.lyrics_flight.acquire(video_id);
        if !is_first {
            crate::log::log_once("LYRICS", &format!("Waiting for in-progress fetch: {video_id}"));
            let result = SingleFlight::wait(receiver).await;
            return match result {
                Some(data) => FetchLyricsResult {
                    success: true,
                    provider: get_lyrics_provider(&[Some(&data)]),
                    data: Some(data),
                    ..Default::default()
                },
                None => FetchLyricsResult {
                    success: false,
                    error: Some("No lyrics found".into()),
                    ..Default::default()
                },
            };
        }

        let result = self
            .fetch_lyrics_inner(
                video_id, artist, title, album, duration, broadcast, options,
            )
            .await;
        self.lyrics_flight.complete(video_id, result.clone());

        match result {
            Some(data) => FetchLyricsResult {
                success: true,
                provider: get_lyrics_provider(&[Some(&data)]),
                data: Some(data),
                ..Default::default()
            },
            None => FetchLyricsResult {
                success: false,
                error: Some("No lyrics found".into()),
                ..Default::default()
            },
        }
    }

    async fn fetch_lyrics_inner(
        self: &Arc<Self>,
        video_id: &str,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
        broadcast: Option<&Broadcast>,
        options: &FetchOptions,
    ) -> Option<Value> {
        let fetch_started = std::time::Instant::now();
        let cache_generation = self.lyrics_cache.generation(video_id);
        crate::log::log_once(
            "LYRICS",
            &format!("Fetching for: \"{title}\" by \"{artist}\" ({video_id})"),
        );
        let artist_candidates = build_artist_candidates(artist);
        let cleaned_title = normalize_title_for_lyrics_fallback(title);
        let should_try_cleaned = !cleaned_title.is_empty() && cleaned_title != title;

        // Query lrc.red and LRCLIB concurrently so non-word-synced songs never pay a sequential waterfall.
        let lrc_red_fut = async {
            let started = std::time::Instant::now();
            let mut found = self
                .find_lrc_red_candidate(&artist_candidates, title, duration)
                .await;
            if found.is_none() && should_try_cleaned {
                found = self
                    .find_lrc_red_candidate(&artist_candidates, &cleaned_title, duration)
                    .await;
            }
            crate::log::log_event(
                "info",
                "LYRICS",
                &format!(
                    "[PROVIDER] lrc.red: {} in {} ms",
                    match found.as_ref() {
                        Some((item, matched)) => format!(
                            "{} match (matched: {matched})",
                            sync_label(lyric_sync(item))
                        ),
                        None => "no match".to_string(),
                    },
                    started.elapsed().as_millis()
                ),
            );
            found
        };

        let lrclib_fut = async {
            let started = std::time::Instant::now();
            let (album_match, no_album_match, cleaned_match) = futures::join!(
                self.find_lyrics_in_search_pass(&artist_candidates, title, album, duration, ""),
                self.find_lyrics_in_search_pass(
                    &artist_candidates,
                    title,
                    "",
                    duration,
                    " (no-album)"
                ),
                async {
                    if should_try_cleaned {
                        self.find_lyrics_in_search_pass(
                            &artist_candidates,
                            &cleaned_title,
                            "",
                            duration,
                            &format!(" (cleaned-title: {cleaned_title})"),
                        )
                        .await
                    } else {
                        None
                    }
                }
            );
            let found = album_match.or(no_album_match).or(cleaned_match);
            crate::log::log_event(
                "info",
                "LYRICS",
                &format!(
                    "[PROVIDER] lrclib: {} in {} ms",
                    match found.as_ref() {
                        Some((item, matched)) => format!(
                            "{} match (matched: {matched})",
                            sync_label(lyric_sync(item))
                        ),
                        None => "no match".to_string(),
                    },
                    started.elapsed().as_millis()
                ),
            );
            found
        };

        let (lrc_red_match, lrclib_match) = futures::join!(lrc_red_fut, lrclib_fut);

        // Prefer the richer sync level; lrc.red wins ties as the primary.
        let (best_match, matched, provider) = match (lrc_red_match, lrclib_match) {
            (Some((red, red_matched)), Some((lib, lib_matched))) => {
                if lyric_sync(&lib) < lyric_sync(&red) {
                    (lib, lib_matched, "lrclib")
                } else {
                    (red, red_matched, "lrc.red")
                }
            }
            (Some((red, red_matched)), None) => (red, red_matched, "lrc.red"),
            (None, Some((lib, lib_matched))) => (lib, lib_matched, "lrclib"),
            (None, None) => return None,
        };
        let matched_candidate = Some(matched);

        let lyrics_data = build_lyrics_data_from_candidate(&best_match);
        if !has_synced_lyrics(&lyrics_data) {
            crate::log::log_once(
                "LYRICS",
                &format!("No synced lyrics found for: {title} by {artist}"),
            );
            return None;
        }
        crate::log::log_event(
            "info",
            "LYRICS",
            &format!(
                "[PROVIDER] Selected {provider} ({}) for: {title} by {artist} ({} ms)",
                sync_label(lyric_sync(&best_match)),
                fetch_started.elapsed().as_millis()
            ),
        );
        let data = with_lyrics_provider(&lyrics_data, provider);
        let entry = Arc::new(lyrics_cache_entry(
            video_id,
            &data,
            provider,
            matched_candidate.as_deref(),
        ));
        if self.lyrics_cache.generation(video_id) != cache_generation {
            crate::log::log_event(
                "info",
                "LYRICS-CACHE",
                &format!("Newer lyrics were cached meanwhile for {video_id}; keeping them"),
            );
        } else if let Err(error) = self
            .lyrics_cache
            .save(video_id, artist, title, entry)
            .await
        {
            crate::log::log_event(
                "error",
                "LYRICS-CACHE",
                &format!("Error saving cache after set: {error}"),
            );
        }
        let post_save_gen = self.lyrics_cache.generation(video_id);
        let romanized = self.attach_romanization(video_id, &data).await;
        let stream_ctx = broadcast.map(|b| BroadcastContext {
            video_id: video_id.to_string(),
            artist: artist.to_string(),
            title: title.to_string(),
            provider: provider.to_string(),
            matched_candidate: matched_candidate.clone(),
            candidate_offset: None,
            total_candidates: None,
            duration,
            cache_generation: post_save_gen,
            broadcast: Arc::clone(b),
        });
        let response_data = self
            .attach_translation_or_stream(video_id, &romanized, duration, options, stream_ctx)
            .await;
        if let Some(broadcast) = broadcast {
            broadcast(json!({
                "type": "lyrics_updated",
                "data": {
                    "videoId": video_id,
                    "artist": artist,
                    "title": title,
                    "provider": provider,
                    "matchedCandidate": matched_candidate,
                    "lyrics": response_data,
                }
            }));
        }
        Some(response_data)
    }

    /// Collects all unique synced candidates from both providers in parallel.
    pub async fn collect_lyrics_candidates(
        &self,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
    ) -> Vec<(Value, String)> {
        let artist_candidates = build_artist_candidates(artist);
        let cleaned_title = normalize_title_for_lyrics_fallback(title);
        let mut search_tasks: Vec<(String, String, String, String)> = Vec::new();
        for candidate in &artist_candidates {
            search_tasks.push((
                candidate.clone(),
                title.to_string(),
                album.to_string(),
                String::new(),
            ));
            search_tasks.push((
                candidate.clone(),
                title.to_string(),
                String::new(),
                " (no-album)".to_string(),
            ));
            if !cleaned_title.is_empty() && cleaned_title != title {
                search_tasks.push((
                    candidate.clone(),
                    cleaned_title.clone(),
                    String::new(),
                    format!(" (cleaned-title: {cleaned_title})"),
                ));
            }
        }

        let lrclib_fut = join_all(search_tasks.iter().map(
            |(candidate, search_title, search_album, suffix)| async move {
                let results = self
                    .lrclib
                    .search(search_title, candidate, search_album)
                    .await
                    .unwrap_or_default();
                if results.is_empty() {
                    return Vec::new();
                }
                filter_lyrics_results(&results, candidate, search_title, duration)
                    .into_iter()
                    .map(|item| (item, format!("{candidate}{suffix}")))
                    .collect::<Vec<_>>()
            },
        ));

        let mut lrc_red_tasks: Vec<(String, String)> = vec![(title.to_string(), String::new())];
        if !cleaned_title.is_empty() && cleaned_title != title {
            lrc_red_tasks.push((
                cleaned_title.clone(),
                format!(" (cleaned-title: {cleaned_title})"),
            ));
        }
        let artist_candidates_ref = &artist_candidates;
        let lrc_red_fut = join_all(lrc_red_tasks.iter().map(|(search_title, suffix)| async move {
            let per_artist = artist_candidates_ref.iter().map(|artist| async move {
                self.lrc_red_candidates_for_artist(artist, search_title, duration)
                    .await
                    .into_iter()
                    .map(|item| (item, format!("{artist}{suffix}")))
                    .collect::<Vec<_>>()
            });
            join_all(per_artist)
                .await
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        }));

        let (search_results, lrc_red_results) = futures::join!(lrclib_fut, lrc_red_fut);

        let mut candidate_map: Vec<(String, Value, String)> = Vec::new();
        let mut push_candidate = |item: Value, matched: String| {
            if !is_lyrics_candidate_usable(&item, duration) || !lyric_sync(&item).is_synced() {
                return;
            }
            let key = build_lyrics_candidate_key(&item);
            if candidate_map.iter().any(|(k, _, _)| *k == key) {
                return;
            }
            candidate_map.push((key, item, matched));
        };
        for task_results in lrc_red_results {
            for (item, matched) in task_results {
                push_candidate(item, matched);
            }
        }
        for task_results in search_results {
            for (item, matched) in task_results {
                push_candidate(item, matched);
            }
        }
        candidate_map.sort_by_key(|(_, item, _)| lyric_sync(item));
        let mut seen: HashSet<String> = HashSet::new();
        candidate_map.retain(|(_, item, _)| match lyrics_text_fingerprint(item) {
            Some(fingerprint) => seen.insert(fingerprint),
            None => true,
        });
        candidate_map
            .into_iter()
            .map(|(_, item, matched)| (item, matched))
            .collect()
    }

    pub async fn fetch_lyrics_candidate(
        self: &Arc<Self>,
        video_id: &str,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
        candidate_offset: i64,
        broadcast: Option<&Broadcast>,
        options: &FetchOptions,
    ) -> CandidateResult {
        let candidates = self
            .collect_lyrics_candidates(artist, title, album, duration)
            .await;
        let safe_offset = candidate_offset.max(0) as usize;
        let selected = candidates.get(safe_offset);
        let data = selected
            .map(|(item, _)| build_lyrics_data_from_candidate(item))
            .unwrap_or(Value::Null);
        let matched_candidate = selected.map(|(_, matched)| matched.clone());
        let total_candidates = candidates.len();
        match selected {
            Some((item, matched)) => crate::log::log_event(
                "success",
                "LYRICS",
                &format!(
                    "[CANDIDATE] showing {}/{total_candidates} ({}) for: {title} by {artist} (matched: {matched})",
                    safe_offset + 1,
                    sync_label(lyric_sync(item))
                ),
            ),
            None => crate::log::log_event(
                "warn",
                "LYRICS",
                &format!(
                    "[CANDIDATE] no lyrics at offset {safe_offset} ({total_candidates} candidates) for: {title} by {artist}"
                ),
            ),
        }

        if data.is_null() || !has_synced_lyrics(&data) {
            return CandidateResult {
                success: false,
                error: Some("No synced lyrics candidate found".into()),
                candidate_offset: safe_offset,
                total_candidates,
                ..Default::default()
            };
        }

        let provider = get_lyrics_provider(&[Some(&data)]);
        let entry = Arc::new(lyrics_cache_entry(
            video_id,
            &data,
            &provider,
            matched_candidate.as_deref(),
        ));
        if let Err(error) = self
            .lyrics_cache
            .save(video_id, artist, title, entry)
            .await
        {
            crate::log::log_event(
                "error",
                "LYRICS-CACHE",
                &format!("Error saving alternate candidate cache after set: {error}"),
            );
        }
        let post_save_gen = self.lyrics_cache.generation(video_id);
        let romanized = self.attach_romanization(video_id, &data).await;
        let response_provider = get_lyrics_provider(&[Some(&romanized)]);
        let stream_ctx = broadcast.map(|b| BroadcastContext {
            video_id: video_id.to_string(),
            artist: artist.to_string(),
            title: title.to_string(),
            provider: response_provider.clone(),
            matched_candidate: matched_candidate.clone(),
            candidate_offset: Some(safe_offset),
            total_candidates: Some(total_candidates),
            duration,
            cache_generation: post_save_gen,
            broadcast: Arc::clone(b),
        });
        let response_data = self
            .attach_translation_or_stream(video_id, &romanized, duration, options, stream_ctx)
            .await;

        if let Some(broadcast) = broadcast {
            broadcast(json!({
                "type": "lyrics_updated",
                "data": {
                    "videoId": video_id,
                    "artist": artist,
                    "title": title,
                    "provider": response_provider,
                    "matchedCandidate": matched_candidate,
                    "candidateOffset": safe_offset,
                    "totalCandidates": total_candidates,
                    "lyrics": response_data,
                }
            }));
        }

        CandidateResult {
            success: true,
            data: Some(response_data),
            provider: response_provider,
            matched_candidate,
            candidate_offset: safe_offset,
            total_candidates,
            error: None,
        }
    }
}

fn build_artist_candidates(artist: &str) -> Vec<String> {
    let mut artist_candidates = vec![artist.to_string()];
    for candidate in split_artists(artist) {
        if candidate != artist && !artist_candidates.contains(&candidate) {
            artist_candidates.push(candidate);
        }
    }
    artist_candidates
}

fn sync_label(sync: LyricSync) -> &'static str {
    match sync {
        LyricSync::Word => "word-synced",
        LyricSync::Line => "line-synced",
        LyricSync::None => "plain",
    }
}

fn lrc_line_count(value: Option<&Value>) -> usize {
    match value {
        Some(Value::String(text)) => text.lines().filter(|line| !line.trim().is_empty()).count(),
        Some(Value::Array(lines)) => lines.len(),
        _ => 0,
    }
}

const TRANSLATION_REVISION: u32 = 4;

fn song_language(lines: &[TranslatedLine]) -> String {
    let most_common = |foreign_only: bool| {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for line in lines {
            let foreign = !line.text.is_empty() && line.language != "en";
            if line.language.is_empty() || (foreign_only && !foreign) {
                continue;
            }
            match counts.iter_mut().find(|(l, _)| *l == line.language) {
                Some((_, count)) => *count += 1,
                None => counts.push((line.language.as_str(), 1)),
            }
        }
        counts
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(language, _)| language.to_string())
    };
    most_common(true)
        .or_else(|| most_common(false))
        .unwrap_or_default()
}

fn translated_line_count(data: &Value) -> usize {
    data.get("translatedSyncedLyrics")
        .and_then(|value| value.as_array())
        .map(|lines| lines.len())
        .unwrap_or(0)
}

fn lrc_red_search_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        match c {
            '\'' | '\u{2019}' => {}
            c if c.is_alphanumeric() => {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push(c);
            }
            _ => pending_space = true,
        }
    }
    out
}

fn artist_split_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i),|&| and |;").expect("valid artist split regex"))
}

pub fn split_artists(artist: &str) -> Vec<String> {
    artist_split_regex()
        .split(artist)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::CacheNaming;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn artist_splitting_works() {
        assert_eq!(split_artists("A, B & C and D; E"), vec!["A", "B", "C", "D", "E"]);
        assert_eq!(split_artists("Anderson .Paak"), vec!["Anderson .Paak"]);
    }

    #[test]
    fn lrc_red_queries_strip_apostrophes() {
        assert_eq!(
            lrc_red_search_safe("Merry Christmas, Please Don't Call"),
            "Merry Christmas Please Dont Call"
        );
        assert_eq!(lrc_red_search_safe("Guns N\u{2019} Roses"), "Guns N Roses");
    }

    struct DetectEs;
    impl crate::romanization::Romanizer for DetectEs {
        fn detect_language(&self, _text: &str) -> Option<String> {
            Some("es".into())
        }
        fn romanize_japanese(&self, _text: &str) -> Option<String> {
            None
        }
        fn romanize_korean(&self, _text: &str) -> Option<String> {
            None
        }
        fn romanize_chinese(&self, _text: &str) -> Option<String> {
            None
        }
    }

    async fn spawn_mock(routes: Vec<(&'static str, String)>) -> String {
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
                let body = routes
                    .iter()
                    .find(|(prefix, _)| path.starts_with(prefix))
                    .map(|(_, body)| body.clone())
                    .unwrap_or_else(|| "null".to_string());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn fetch_lyrics_streams_translation_on_ws_and_caches_for_next_hit() {
        let dir = std::env::temp_dir().join(format!(
            "lyrics-pipeline-stream-{}",
            crate::cache::now_ms()
        ));
        let mock = spawn_mock(vec![
            (
                "/api/search",
                json!([{
                    "trackName": "Song",
                    "artistName": "Artist",
                    "duration": 200,
                    "syncedLyrics": "[00:01.00] hola amigo",
                    "plainLyrics": "hola amigo"
                }])
                .to_string(),
            ),
            (
                "/translate_a/t",
                json!([["hello friend", "es"]]).to_string(),
            ),
        ])
        .await;

        let naming = Arc::new(CacheNaming::new());
        let pipeline = Arc::new(Pipeline::new(
            Arc::new(DetectEs),
            LrcRedClient::new(mock.clone()),
            LrclibClient::new(mock.clone()),
            TranslateClient::new(format!("{mock}/translate_a")),
            Arc::new(LyricsCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(RomanizationCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(TranslationCache::new(&dir, 300, naming)),
        ));

        let messages = Arc::new(parking_lot::Mutex::new(Vec::<Value>::new()));
        let sink = Arc::clone(&messages);
        let broadcast: Broadcast = Arc::new(move |value| sink.lock().push(value));

        let result = pipeline
            .fetch_lyrics(
                "vid-stream",
                "Artist",
                "Song",
                "",
                200.0,
                Some(&broadcast),
                &FetchOptions::default(),
            )
            .await;
        assert!(result.success, "{result:?}");
        let data = result.data.unwrap();
        assert_eq!(result.provider, "lrclib");
        assert_eq!(data["translationState"], json!("pending"));
        assert!(data["lines"].is_array());

        // Wait briefly for the Option A background translation push on the same /ws channel.
        for _ in 0..40 {
            if messages.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        {
            let pushed = messages.lock();
            assert_eq!(pushed.len(), 2, "expected initial + translated lyrics_updated pushes");
            assert_eq!(pushed[1]["type"], json!("lyrics_updated"));
            assert_eq!(pushed[1]["data"]["lyrics"]["translationState"], json!("ready"));
            assert_eq!(
                pushed[1]["data"]["lyrics"]["translatedSyncedLyrics"][0]["text"],
                json!("hello friend")
            );
            // Structured lines should have the translated text merged in.
            let lines = pushed[1]["data"]["lyrics"]["lines"].as_array().unwrap();
            assert!(lines.iter().any(|l| l["tr"] == json!("hello friend")));
        }

        // Next call is served immediately from both lyrics + translation caches with no broadcast.
        let second = pipeline
            .fetch_lyrics(
                "vid-stream",
                "Artist",
                "Song",
                "",
                200.0,
                Some(&broadcast),
                &FetchOptions::default(),
            )
            .await;
        assert!(second.success && second.cached);
        assert_eq!(second.data.unwrap()["translationState"], json!("ready"));
        assert_eq!(messages.lock().len(), 2);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn picked_candidate_overwrites_the_cache_and_is_served_from_it() {
        let dir = std::env::temp_dir().join(format!(
            "lyrics-pipeline-candidate-{}",
            crate::cache::now_ms()
        ));
        let mock = spawn_mock(vec![(
            "/api/search",
            json!([
                {
                    "trackName": "Song", "artistName": "Artist", "duration": 200,
                    "syncedLyrics": "[00:01.00] first candidate"
                },
                {
                    "trackName": "Song", "artistName": "Artist", "duration": 192,
                    "syncedLyrics": "[00:01.00] second candidate"
                }
            ])
            .to_string(),
        )])
        .await;
        let naming = Arc::new(CacheNaming::new());
        let pipeline = Arc::new(Pipeline::new(
            Arc::new(DetectEs),
            LrcRedClient::new(mock.clone()),
            LrclibClient::new(mock.clone()),
            TranslateClient::new(format!("{mock}/translate_a")),
            Arc::new(LyricsCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(RomanizationCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(TranslationCache::new(&dir, 300, naming)),
        ));

        let initial = pipeline
            .fetch_lyrics("vid3", "Artist", "Song", "", 200.0, None, &FetchOptions::default())
            .await;
        assert!(initial.success, "{initial:?}");
        assert_eq!(
            initial.data.unwrap()["syncedLyrics"],
            json!("[00:01.00] first candidate")
        );

        let picked = pipeline
            .fetch_lyrics_candidate(
                "vid3",
                "Artist",
                "Song",
                "",
                200.0,
                1,
                None,
                &FetchOptions::default(),
            )
            .await;
        assert!(picked.success, "{picked:?}");
        assert_eq!(picked.candidate_offset, 1);
        assert_eq!(picked.total_candidates, 2);

        let again = pipeline
            .fetch_lyrics("vid3", "Artist", "Song", "", 200.0, None, &FetchOptions::default())
            .await;
        assert!(again.success && again.cached);
        assert_eq!(
            again.data.unwrap()["syncedLyrics"],
            json!("[00:01.00] second candidate")
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn word_synced_lrclib_beats_line_synced_lrc_red() {
        let dir = std::env::temp_dir().join(format!(
            "lyrics-pipeline-word-over-line-{}",
            crate::cache::now_ms()
        ));
        let word_lrc = "[00:01.00] <00:01.00> hello <00:01.50> world\n[00:02.00] bye";
        let mock = spawn_mock(vec![
            (
                "/search.json",
                json!({"hits": [{
                    "isrc": "GBAYE9200070",
                    "title": "Song",
                    "artist": "Artist",
                    "album": "Album",
                    "duration": 200
                }]})
                .to_string(),
            ),
            (
                "/s/GBAYE9200070.lrc",
                "[00:01.00] line one\n[00:02.00] line two".to_string(),
            ),
            (
                "/api/search",
                json!([{
                    "trackName": "Song", "artistName": "Artist", "duration": 200,
                    "syncedLyrics": word_lrc
                }])
                .to_string(),
            ),
        ])
        .await;
        let naming = Arc::new(CacheNaming::new());
        let pipeline = Arc::new(Pipeline::new(
            Arc::new(DetectEs),
            LrcRedClient::new(mock.clone()),
            LrclibClient::new(mock.clone()),
            TranslateClient::new(format!("{mock}/translate_a")),
            Arc::new(LyricsCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(RomanizationCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(TranslationCache::new(&dir, 300, naming)),
        ));
        let result = pipeline
            .fetch_lyrics("prio", "Artist", "Song", "", 200.0, None, &FetchOptions::default())
            .await;
        assert!(result.success, "{result:?}");
        assert_eq!(result.provider, "lrclib");
        assert_eq!(result.data.unwrap()["wordSyncedLyrics"], json!(word_lrc));
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
