//! The lyrics fetch pipeline, ported from `lib/lyrics.js`.

use std::collections::HashMap;
use std::sync::Arc;

use futures::future::join_all;
use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use tokio::sync::watch;

use crate::cache::{
    lyrics_cache_entry, LyricsCache, RomanizationCache, TranslationCache,
};
use crate::js;
use crate::language::{
    get_translation_language_meta, should_translate_lyric_line, TranslationLanguageMeta,
};
use crate::lrclib::LrclibClient;
use crate::lrc::{
    normalize_lyrics_data_for_cache, parse_synced_lyrics_for_romanization, SyncedLine,
};
use crate::matching::{
    build_lyrics_candidate_key, build_lyrics_data_from_candidate, filter_lyrics_results,
    format_lyrics_provider, get_lyrics_provider, has_any_lyrics, has_synced_lyrics,
    is_lyrics_candidate_usable, normalize_title_for_lyrics_fallback, select_best_match,
    with_lyrics_provider,
};
use crate::musixmatch::{MusixmatchClient, MusixmatchQuery};
use crate::romanization::{
    attach_romanization_payload, build_romanized_lyrics_data, is_romanizable_lyrics_data,
    Romanizer,
};
use crate::translation::TranslateClient;

pub type Broadcast = Arc<dyn Fn(Value) + Send + Sync>;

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

/// Share one in-flight computation per key, returning the same result to all
/// waiters (including a negative result, which is the Q2 fix).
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

pub struct Pipeline {
    pub romanizer: Arc<dyn Romanizer>,
    pub lrclib: LrclibClient,
    pub musixmatch: MusixmatchClient,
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
        lrclib: LrclibClient,
        musixmatch: MusixmatchClient,
        translate: TranslateClient,
        lyrics_cache: Arc<LyricsCache>,
        romanization_cache: Arc<RomanizationCache>,
        translation_cache: Arc<TranslationCache>,
    ) -> Self {
        Self {
            romanizer,
            lrclib,
            musixmatch,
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
            return json!({});
        }
        let hash = Self::source_hash(data);
        if let Some(cached) = self.romanization_cache.get(video_id).await {
            let cached_hash = cached.get("sourceHash").and_then(|v| v.as_str());
            let valid = cached_hash.map(|h| h == hash).unwrap_or(true);
            if valid {
                if let Some(data) = cached.get("data") {
                    if data.is_object() {
                        return data.clone();
                    }
                }
            }
        }
        let payload = build_romanized_lyrics_data(self.romanizer.as_ref(), data);
        if payload
            .as_object()
            .map(|o| !o.is_empty())
            .unwrap_or(false)
        {
            self.romanization_cache
                .set(video_id, &payload, Some(&hash))
                .await;
        }
        payload
    }

    /// `attachRomanization(videoId, data)`.
    pub async fn attach_romanization(&self, video_id: &str, data: &Value) -> Value {
        let payload = self.resolve_romanization_payload(video_id, data).await;
        attach_romanization_payload(data, &payload)
    }

    // ----- translation --------------------------------------------------

    fn translation_meta(&self, data: &Value, excluded: &[String]) -> TranslationLanguageMeta {
        get_translation_language_meta(self.romanizer.as_ref(), data, excluded)
    }

    async fn build_translated_lyrics_data(&self, data: &Value) -> Value {
        let normalized = normalize_lyrics_data_for_cache(data);
        let synced_source = data
            .get("syncLyrics")
            .filter(|v| js::js_truthy(v))
            .or_else(|| data.get("syncedLyrics").filter(|v| js::js_truthy(v)))
            .or_else(|| data.get("synced").filter(|v| js::js_truthy(v)))
            .or_else(|| normalized.get("syncedLyrics"));
        let synced_lines = parse_synced_lyrics_for_romanization(synced_source);
        if synced_lines.is_empty() {
            return json!({});
        }
        let eligible: Vec<&SyncedLine> = synced_lines
            .iter()
            .filter(|line| should_translate_lyric_line(self.romanizer.as_ref(), &line.text))
            .collect();
        if eligible.is_empty() {
            return json!({});
        }
        let texts: Vec<String> = eligible.iter().map(|line| line.text.clone()).collect();
        let translated_texts = self.translate.translate_lines_to_english(&texts).await;
        let mut translated_synced = Vec::new();
        for (index, line) in eligible.iter().enumerate() {
            let translated = translated_texts
                .get(index)
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            if translated.is_empty() {
                continue;
            }
            translated_synced.push(json!({
                "time": line.time,
                "text": translated,
                "sourceIndex": line.source_index,
            }));
        }
        if translated_synced.is_empty() {
            return json!({});
        }
        json!({ "translatedSyncedLyrics": translated_synced })
    }

    async fn resolve_translation_payload(&self, video_id: &str, data: &Value) -> Value {
        let hash = Self::source_hash(data);
        if let Some(cached) = self.translation_cache.get(video_id).await {
            let cached_hash = cached.get("sourceHash").and_then(|v| v.as_str());
            let valid = cached_hash.map(|h| h == hash).unwrap_or(true);
            if valid {
                if let Some(data) = cached.get("data") {
                    if data.is_object() {
                        crate::log::log_event(
                            "info",
                            "LYRICS",
                            &format!(
                                "[TRANSLATION] Cache hit for {video_id} ({} lines)",
                                data.get("translatedSyncedLyrics")
                                    .and_then(|v| v.as_array())
                                    .map(|a| a.len())
                                    .unwrap_or(0)
                            ),
                        );
                        return data.clone();
                    }
                }
            }
        }

        let (is_first, receiver) = self.translation_flight.acquire(video_id);
        if !is_first {
            return SingleFlight::wait(receiver).await.unwrap_or_else(|| json!({}));
        }
        let payload = self.build_translated_lyrics_data(data).await;
        if payload
            .as_object()
            .map(|o| !o.is_empty())
            .unwrap_or(false)
        {
            self.translation_cache
                .set(video_id, &payload, Some(&hash))
                .await;
        }
        self.translation_flight.complete(video_id, Some(payload.clone()));
        payload
    }

    async fn attach_translation(
        &self,
        video_id: &str,
        data: &Value,
        meta: &TranslationLanguageMeta,
    ) -> Value {
        let mut object = data.as_object().cloned().unwrap_or_default();
        object.insert("translationLanguage".into(), meta.to_json());
        if meta.is_excluded && !meta.force_translate {
            object.insert("translationState".into(), json!("excluded"));
            return Value::Object(object);
        }
        let payload = self.resolve_translation_payload(video_id, data).await;
        let translated = payload
            .get("translatedSyncedLyrics")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty());
        match translated {
            Some(lines) => {
                object.insert(
                    "translatedSyncedLyrics".into(),
                    Value::Array(lines.clone()),
                );
                object.insert("translationState".into(), json!("ready"));
            }
            None => {
                object.insert(
                    "translationState".into(),
                    json!(if meta.is_likely_non_english { "pending" } else { "skipped" }),
                );
            }
        }
        Value::Object(object)
    }

    async fn attach_cached_translation(
        &self,
        video_id: &str,
        data: &Value,
        meta: &TranslationLanguageMeta,
    ) -> Value {
        let mut object = data.as_object().cloned().unwrap_or_default();
        object.insert("translationLanguage".into(), meta.to_json());
        if meta.is_excluded && !meta.force_translate {
            object.insert("translationState".into(), json!("excluded"));
            return Value::Object(object);
        }
        let cached = self.translation_cache.get(video_id).await;
        let lines = cached
            .as_ref()
            .and_then(|entry| entry.get("data"))
            .and_then(|data| data.get("translatedSyncedLyrics"))
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
            .cloned();
        match lines {
            Some(lines) => {
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!("[TRANSLATION] Cache hit for {video_id} ({} lines)", lines.len()),
                );
                object.insert("translatedSyncedLyrics".into(), Value::Array(lines));
                object.insert("translationState".into(), json!("ready"));
            }
            None => {
                object.insert(
                    "translationState".into(),
                    json!(if meta.is_likely_non_english { "pending" } else { "skipped" }),
                );
            }
        }
        Value::Object(object)
    }

    /// `attachTranslationForDelivery(videoId, data, options)`.
    async fn attach_translation_for_delivery(
        &self,
        video_id: &str,
        data: &Value,
        options: &FetchOptions,
    ) -> Value {
        let meta = self.translation_meta(data, &options.excluded_languages);
        if meta.is_excluded && !meta.force_translate {
            let mut object = data.as_object().cloned().unwrap_or_default();
            object.insert("translationLanguage".into(), meta.to_json());
            object.insert("translationState".into(), json!("excluded"));
            return Value::Object(object);
        }
        if meta.is_likely_non_english {
            self.attach_translation(video_id, data, &meta).await
        } else {
            self.attach_cached_translation(video_id, data, &meta).await
        }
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
            let results = self.lrclib.search(search_title, candidate, album).await;
            let results = results?;
            if results.is_empty() {
                return None;
            }
            let filtered = filter_lyrics_results(&results, candidate, search_title, duration);
            if filtered.is_empty() {
                return None;
            }
            let best_match = select_best_match(&filtered, duration)?;
            let has_synced = best_match
                .get("syncedLyrics")
                .map(js::js_truthy)
                .unwrap_or(false)
                || best_match.get("syncLyrics").map(js::js_truthy).unwrap_or(false);
            let best_duration = best_match
                .get("duration")
                .map(js::js_number)
                .unwrap_or(0.0);
            if !has_synced && duration > 0.0 && (best_duration - duration).abs() > 15.0 {
                return None;
            }
            if !has_synced
                && !best_match
                    .get("plainLyrics")
                    .map(js::js_truthy)
                    .unwrap_or(false)
            {
                return None;
            }
            Some((best_match, format!("{candidate}{matched_suffix}")))
        });
        join_all(futures).await.into_iter().flatten().next()
    }

    // ----- public API ---------------------------------------------------

    /// `fetchLyrics(...)`.
    pub async fn fetch_lyrics(
        &self,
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
        let mut cached_fallback: Option<Arc<Value>> = None;
        if let Some(entry) = cached {
            let data = entry.get("data").cloned().unwrap_or(Value::Null);
            let has_synced_in_cache = has_synced_lyrics(&data);
            if !has_synced_in_cache
                && data.get("plainLyrics").map(js::js_truthy).unwrap_or(false)
            {
                cached_fallback = Some(entry);
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!("Plain-only cache for videoId: {video_id}, attempting fresh fetch"),
                );
            } else {
                let cached_provider = get_lyrics_provider(&[
                    Some(&entry.get("provider").cloned().unwrap_or(Value::Null)),
                    Some(&data),
                ]);
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!(
                        "Using {} lyrics from cache for videoId: {video_id}",
                        format_lyrics_provider(&cached_provider)
                    ),
                );
                let mut response_data = self.attach_romanization(video_id, &data).await;
                response_data = self
                    .attach_translation_for_delivery(video_id, &response_data, options)
                    .await;
                return FetchLyricsResult {
                    success: true,
                    data: Some(response_data),
                    cached: true,
                    provider: cached_provider,
                    ..Default::default()
                };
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
        self.lyrics_flight
            .complete(video_id, result.clone());

        match result {
            Some(data) => FetchLyricsResult {
                success: true,
                provider: get_lyrics_provider(&[Some(&data)]),
                data: Some(data),
                ..Default::default()
            },
            None => match cached_fallback {
                Some(fallback) => {
                    let fallback_provider = get_lyrics_provider(&[
                        Some(&fallback.get("provider").cloned().unwrap_or(Value::Null)),
                        fallback.get("data"),
                    ]);
                    crate::log::log_once(
                        "LYRICS",
                        &format!(
                            "Returning plain-only cached lyrics for videoId: {video_id} after failed refresh"
                        ),
                    );
                    let data = fallback.get("data").cloned().unwrap_or(Value::Null);
                    let mut response_data = self.attach_romanization(video_id, &data).await;
                    response_data = self
                        .attach_translation_for_delivery(video_id, &response_data, options)
                        .await;
                    FetchLyricsResult {
                        success: true,
                        data: Some(response_data),
                        cached: true,
                        fallback: true,
                        provider: fallback_provider,
                        ..Default::default()
                    }
                }
                None => FetchLyricsResult {
                    success: false,
                    error: Some("No lyrics found".into()),
                    ..Default::default()
                },
            },
        }
    }

    async fn fetch_lyrics_inner(
        &self,
        video_id: &str,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
        broadcast: Option<&Broadcast>,
        options: &FetchOptions,
    ) -> Option<Value> {
        crate::log::log_once(
            "LYRICS",
            &format!("Fetching for: \"{title}\" by \"{artist}\" ({video_id})"),
        );
        let individual_artists: Vec<String> = artist_split_regex()
            .split(artist)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut artist_candidates = vec![artist.to_string()];
        for candidate in individual_artists {
            if candidate != artist && !artist_candidates.contains(&candidate) {
                artist_candidates.push(candidate);
            }
        }
        let cleaned_title = normalize_title_for_lyrics_fallback(title);
        let should_try_cleaned = !cleaned_title.is_empty() && cleaned_title != title;

        let (album_match, no_album_match, cleaned_match) = futures::join!(
            self.find_lyrics_in_search_pass(&artist_candidates, title, album, duration, ""),
            self.find_lyrics_in_search_pass(&artist_candidates, title, "", duration, " (no-album)"),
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

        let best_search_match = album_match.or(no_album_match).or(cleaned_match.clone());
        let mut data: Option<Value> = None;
        let mut matched_candidate: Option<String> = None;
        let mut provider = "lrclib".to_string();
        if let Some((best_match, matched)) = best_search_match {
            if cleaned_match.is_some() && matched.contains("cleaned-title") {
                crate::log::log_once(
                    "LYRICS",
                    &format!("Retrying with cleaned title: \"{cleaned_title}\""),
                );
            }
            let mut source = Map::new();
            if let Some(synced) = best_match.get("syncedLyrics") {
                source.insert("syncedLyrics".into(), synced.clone());
            }
            if let Some(plain) = best_match.get("plainLyrics") {
                source.insert("plainLyrics".into(), plain.clone());
            }
            data = Some(normalize_lyrics_data_for_cache(&Value::Object(source)));
            matched_candidate = Some(matched);
        }

        let lrclib_data = data.as_ref().map(|d| with_lyrics_provider(d, "lrclib"));
        if !lrclib_data.as_ref().map(has_synced_lyrics).unwrap_or(false) {
            let fallback_reason = if lrclib_data.is_some() {
                "LRCLib returned plain lyrics only"
            } else {
                "LRCLib returned no lyrics"
            };
            crate::log::log_event(
                "info",
                "LYRICS",
                &format!(
                    "Trying Musixmatch fallback for: {title} by {artist} ({fallback_reason})"
                ),
            );
            let musixmatch_data = self
                .musixmatch
                .fetch_lyrics(MusixmatchQuery {
                    artist: artist.to_string(),
                    title: title.to_string(),
                    album: album.to_string(),
                    duration,
                })
                .await;
            if musixmatch_data
                .as_ref()
                .map(has_any_lyrics)
                .unwrap_or(false)
            {
                let mm = musixmatch_data.unwrap();
                provider = "musixmatch".into();
                if let Some(matched) = mm.get("matchedCandidate").and_then(|v| v.as_str()) {
                    matched_candidate = Some(matched.to_string());
                }
                let word_synced = mm
                    .get("wordSyncedLyrics")
                    .map(js::js_truthy)
                    .unwrap_or(false);
                data = Some(with_lyrics_provider(&mm, &provider));
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!(
                        "Using Musixmatch{} lyrics for: {title} by {artist}",
                        if word_synced { " word-synced" } else { "" }
                    ),
                );
            } else if let Some(lrclib) = lrclib_data {
                provider = "lrclib".into();
                data = Some(lrclib);
                crate::log::log_event(
                    "info",
                    "LYRICS",
                    &format!(
                        "Musixmatch fallback unavailable for: {title} by {artist}; keeping LRCLib lyrics"
                    ),
                );
            } else {
                data = None;
            }
        } else {
            provider = "lrclib".into();
            data = lrclib_data;
            crate::log::log_event(
                "info",
                "LYRICS",
                &format!("Using LRCLib lyrics for: {title} by {artist}"),
            );
        }

        let data = data?;
        if !has_any_lyrics(&data) {
            crate::log::log_once(
                "LYRICS",
                &format!("No lyrics found for: {title} by {artist}"),
            );
            return None;
        }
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
            eprintln!("[LYRICS-CACHE] Error saving cache after set: {error}");
        }
        crate::log::log_event(
            "info",
            "LYRICS",
            &format!(
                "✓ Found lyrics for: {title} by {artist}{}",
                matched_candidate
                    .as_deref()
                    .map(|m| format!(" (matched: {m})"))
                    .unwrap_or_default()
            ),
        );
        let mut response_data = self.attach_romanization(video_id, &data).await;
        response_data = self
            .attach_translation_for_delivery(video_id, &response_data, options)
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

    /// `collectLyricsCandidates(artist, title, album, duration)`.
    pub async fn collect_lyrics_candidates(
        &self,
        artist: &str,
        title: &str,
        album: &str,
        duration: f64,
    ) -> Vec<(Value, String)> {
        let individual_artists: Vec<String> = artist_split_regex()
            .split(artist)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut artist_candidates = vec![artist.to_string()];
        for candidate in individual_artists {
            if candidate != artist && !artist_candidates.contains(&candidate) {
                artist_candidates.push(candidate);
            }
        }
        let cleaned_title = normalize_title_for_lyrics_fallback(title);
        let mut search_tasks: Vec<(String, String, String, String)> = Vec::new();
        for candidate in &artist_candidates {
            search_tasks.push((candidate.clone(), title.to_string(), album.to_string(), String::new()));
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

        let musixmatch_future = self.musixmatch.fetch_lyrics(MusixmatchQuery {
            artist: artist.to_string(),
            title: title.to_string(),
            album: album.to_string(),
            duration,
        });
        let search_futures = search_tasks.iter().map(|(candidate, search_title, search_album, suffix)| {
            async move {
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
            }
        });
        let (search_results, musixmatch_candidate) =
            futures::join!(join_all(search_futures), musixmatch_future);

        let mut candidate_map: Vec<(String, Value, String)> = Vec::new();
        let mut push_candidate = |item: Value, matched: String| {
            if !is_lyrics_candidate_usable(&item, duration) {
                return;
            }
            let has_synced = item.get("syncedLyrics").map(js::js_truthy).unwrap_or(false)
                || item.get("syncLyrics").map(js::js_truthy).unwrap_or(false)
                || item
                    .get("wordSyncedLyrics")
                    .map(js::js_truthy)
                    .unwrap_or(false);
            if !has_synced {
                return;
            }
            let key = build_lyrics_candidate_key(&item);
            if candidate_map.iter().any(|(k, _, _)| *k == key) {
                return;
            }
            candidate_map.push((key, item, matched));
        };
        for task_results in search_results {
            for (item, matched) in task_results {
                push_candidate(item, matched);
            }
        }
        if let Some(musixmatch) = musixmatch_candidate {
            let has_synced = musixmatch
                .get("syncedLyrics")
                .map(js::js_truthy)
                .unwrap_or(false);
            let has_word_synced = musixmatch
                .get("wordSyncedLyrics")
                .map(js::js_truthy)
                .unwrap_or(false);
            if has_synced || has_word_synced {
                let item = json!({
                    "provider": "musixmatch",
                    "artistName": artist,
                    "trackName": title,
                    "duration": duration,
                    "syncedLyrics": musixmatch.get("syncedLyrics").cloned().unwrap_or(Value::Null),
                    "wordSyncedLyrics": musixmatch.get("wordSyncedLyrics").cloned().unwrap_or(Value::Null),
                    "plainLyrics": musixmatch.get("plainLyrics").cloned().unwrap_or(Value::String(String::new())),
                });
                let matched = musixmatch
                    .get("matchedCandidate")
                    .and_then(|v| v.as_str())
                    .unwrap_or("musixmatch")
                    .to_string();
                push_candidate(item, matched);
            }
        }
        // Word-synced lyrics are the richest form: rank them first (stable
        // sort, so every other candidate keeps its provider order).
        candidate_map.sort_by_key(|(_, item, _)| {
            if item.get("wordSyncedLyrics").map(js::js_truthy).unwrap_or(false) {
                0
            } else {
                1
            }
        });
        candidate_map
            .into_iter()
            .map(|(_, item, matched)| (item, matched))
            .collect()
    }

    /// `fetchLyricsCandidate(...)`.
    pub async fn fetch_lyrics_candidate(
        &self,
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

        if data.is_null() || !has_synced_lyrics(&data) {
            return CandidateResult {
                success: false,
                error: Some("No synced lyrics candidate found".into()),
                candidate_offset: safe_offset,
                total_candidates: candidates.len(),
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
            eprintln!("[LYRICS-CACHE] Error saving alternate candidate cache after set: {error}");
        }

        let mut response_data = self.attach_romanization(video_id, &data).await;
        response_data = self
            .attach_translation_for_delivery(video_id, &response_data, options)
            .await;
        let response_provider = get_lyrics_provider(&[Some(&response_data)]);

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
                    "totalCandidates": candidates.len(),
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
            total_candidates: candidates.len(),
            error: None,
        }
    }
}

fn artist_split_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i),|&| and |;").expect("valid artist split regex"))
}

/// Exposed for parity tests.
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
    use crate::cache::{LyricsCache, RomanizationCache, TranslationCache};
    use crate::translation::TranslateClient;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn artist_splitting_matches_js() {
        assert_eq!(split_artists("A, B & C and D; E"), vec!["A", "B", "C", "D", "E"]);
        assert_eq!(split_artists("Anderson .Paak"), vec!["Anderson .Paak"]);
    }

    #[test]
    fn source_hash_changes_with_lyrics() {
        let a = json!({"syncedLyrics": "[00:01.00] a"});
        let b = json!({"syncedLyrics": "[00:01.00] b"});
        assert_ne!(Pipeline::source_hash(&a), Pipeline::source_hash(&b));
        assert_eq!(Pipeline::source_hash(&a), Pipeline::source_hash(&a.clone()));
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
    async fn fetch_lyrics_end_to_end_with_caching_and_broadcast() {
        let dir = std::env::temp_dir().join(format!("lyrics-pipeline-test-{}", crate::cache::now_ms()));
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
                "/translate_a/single",
                json!([[["[[LYRICS_LINE_0000]] hola amigo traducido"]]]).to_string(),
            ),
        ])
        .await;

        let pipeline = Pipeline::new(
            Arc::new(DetectEs),
            LrclibClient::new(mock.clone()),
            MusixmatchClient::new(crate::musixmatch::MusixmatchOptions {
                base_url: format!("{mock}/mxm/"),
                ..Default::default()
            }),
            TranslateClient::new(format!("{mock}/translate_a")),
            Arc::new(LyricsCache::new(&dir, 300, Arc::new(CacheNaming::new()))),
            Arc::new(RomanizationCache::new(&dir, 300, Arc::new(CacheNaming::new()))),
            Arc::new(TranslationCache::new(&dir, 300, Arc::new(CacheNaming::new()))),
        );

        let messages = Arc::new(parking_lot::Mutex::new(Vec::<Value>::new()));
        let sink = Arc::clone(&messages);
        let broadcast: Broadcast = Arc::new(move |value| sink.lock().push(value));

        let result = pipeline
            .fetch_lyrics(
                "vid",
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
        assert_eq!(data["syncedLyrics"], json!("[00:01.00] hola amigo"));
        assert_eq!(data["translationState"], json!("ready"));
        assert_eq!(data["translatedSyncedLyrics"][0]["text"], json!("hola amigo traducido"));

        let broadcast_messages = messages.lock();
        assert_eq!(broadcast_messages.len(), 1);
        assert_eq!(broadcast_messages[0]["type"], json!("lyrics_updated"));
        drop(broadcast_messages);

        let cache_file = dir.join("artist-song-vid.json");
        let raw = tokio::fs::read_to_string(&cache_file).await.unwrap();
        assert!(raw.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["provider"], json!("lrclib"));
        assert_eq!(parsed["data"]["syncedLyrics"], json!("[00:01.00] hola amigo"));

        // Second call is served from the memory cache and does not broadcast.
        let second = pipeline
            .fetch_lyrics("vid", "Artist", "Song", "", 200.0, Some(&broadcast), &FetchOptions::default())
            .await;
        assert!(second.success);
        assert!(second.cached);
        assert_eq!(messages.lock().len(), 1);

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn plain_only_cache_is_used_as_fallback() {
        let dir = std::env::temp_dir().join(format!("lyrics-pipeline-test2-{}", crate::cache::now_ms()));
        let naming = Arc::new(CacheNaming::new());
        let cache = LyricsCache::new(&dir, 300, Arc::clone(&naming));
        cache.init().await.unwrap();
        let entry = crate::cache::lyrics_cache_entry(
            "vid2",
            &json!({"plainLyrics": "only plain", "provider": "lrclib"}),
            "lrclib",
            None,
        );
        cache
            .save("vid2", "Artist", "Song", Arc::new(entry))
            .await
            .unwrap();

        let mock = spawn_mock(vec![]).await;
        let pipeline = Pipeline::new(
            Arc::new(DetectEs),
            LrclibClient::new(mock.clone()),
            MusixmatchClient::new(crate::musixmatch::MusixmatchOptions {
                base_url: format!("{mock}/mxm/"),
                ..Default::default()
            }),
            TranslateClient::new(format!("{mock}/translate_a")),
            Arc::new(cache),
            Arc::new(RomanizationCache::new(&dir, 300, Arc::clone(&naming))),
            Arc::new(TranslationCache::new(&dir, 300, naming)),
        );
        let result = pipeline
            .fetch_lyrics("vid2", "Artist", "Song", "", 0.0, None, &FetchOptions::default())
            .await;
        assert!(result.success);
        assert!(result.cached);
        assert!(result.fallback);
        assert_eq!(result.data.unwrap()["plainLyrics"], json!("only plain"));
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
