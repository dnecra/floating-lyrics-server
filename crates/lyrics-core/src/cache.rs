//! Disk + memory caches, byte-compatible with the Node implementation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::lrc::{normalize_lyrics_data_for_cache, sanitize_lyrics_cache_data};
use crate::video_id::is_safe_video_id;

pub const ROMANIZATION_CACHE_SUFFIX: &str = ".romanized.json";
pub const TRANSLATION_CACHE_SUFFIX: &str = ".translated.en.json";

/// Milliseconds since the Unix epoch, mirroring `Date.now()`.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn number(value: f64) -> Value {
    crate::js::js_number_to_json(value)
}

fn entry_timestamp(entry: &Value) -> f64 {
    entry
        .get("timestamp")
        .map(crate::js::js_number)
        .unwrap_or(0.0)
}

async fn write_json_atomically(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let text = format!("{}\n", serde_json::to_string_pretty(value)?);
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("json")
    ));
    tokio::fs::write(&tmp, text).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

/// Generic in-memory cache pruned by entry timestamp.
#[derive(Default)]
struct MemoryCache {
    entries: HashMap<String, Value>,
}

impl MemoryCache {
    fn get(&self, key: &str) -> Option<Value> {
        self.entries.get(key).cloned()
    }

    fn set(&mut self, key: String, value: Value, max_entries: usize) {
        self.entries.insert(key, value);
        self.prune(max_entries);
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    fn prune(&mut self, max_entries: usize) {
        if self.entries.is_empty() {
            return;
        }
        if max_entries == 0 {
            self.entries.clear();
            return;
        }
        if self.entries.len() <= max_entries {
            return;
        }
        let mut entries: Vec<(String, f64)> = self
            .entries
            .iter()
            .map(|(key, value)| (key.clone(), entry_timestamp(value)))
            .collect();
        entries.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let remove_count = entries.len() - max_entries;
        for (key, _) in entries.into_iter().take(remove_count) {
            self.entries.remove(&key);
        }
    }
}

/// The main lyrics cache (`<videoId>.json` plus the legacy single file).
pub struct LyricsCache {
    dir: PathBuf,
    memory: Mutex<MemoryCache>,
}

impl LyricsCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            memory: Mutex::new(MemoryCache::default()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub async fn init(&self) -> std::io::Result<()> {
        tokio::fs::create_dir_all(&self.dir).await
    }

    pub fn memory_get(&self, video_id: &str) -> Option<Value> {
        self.memory.lock().get(video_id)
    }

    pub fn memory_set(&self, video_id: &str, entry: Value) {
        // LYRICS_CACHE_MAX_ENTRIES is Infinity in the Node build.
        self.memory.lock().set(video_id.to_string(), entry, usize::MAX);
    }

    /// `loadLyricsCacheEntryFromDisk(videoId)`.
    pub async fn load(&self, video_id: &str) -> Option<Value> {
        if !is_safe_video_id(video_id) {
            return None;
        }
        if let Some(cached) = self.memory_get(video_id) {
            return Some(cached);
        }
        let path = self.dir.join(format!("{video_id}.json"));
        if let Ok(raw) = tokio::fs::read_to_string(&path).await {
            if let Ok(entry) = serde_json::from_str::<Value>(&raw) {
                if entry.get("timestamp").map(crate::js::js_truthy).unwrap_or(false) {
                    let mut sanitized = entry.as_object().cloned().unwrap_or_default();
                    let data = sanitize_lyrics_cache_data(entry.get("data").unwrap_or(&Value::Null));
                    sanitized.insert("data".into(), data);
                    let sanitized = Value::Object(sanitized);
                    self.memory_set(video_id, sanitized.clone());
                    return Some(sanitized);
                }
            }
        }

        // Legacy single-file cache, migrated on first hit.
        let legacy_path = self.dir.join("lyrics-cache.json");
        if let Ok(raw) = tokio::fs::read_to_string(&legacy_path).await {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                if let Some(legacy_entry) = parsed.get(video_id) {
                    if legacy_entry
                        .get("timestamp")
                        .map(crate::js::js_truthy)
                        .unwrap_or(false)
                    {
                        let mut sanitized = legacy_entry.as_object().cloned().unwrap_or_default();
                        let data = sanitize_lyrics_cache_data(
                            legacy_entry.get("data").unwrap_or(&Value::Null),
                        );
                        sanitized.insert("data".into(), data);
                        let sanitized = Value::Object(sanitized);
                        self.memory_set(video_id, sanitized.clone());
                        let _ = self.save(video_id, &sanitized).await;
                        return Some(sanitized);
                    }
                }
            }
        }
        None
    }

    /// `saveLyricsCacheEntryToDisk(videoId, entry)`.
    pub async fn save(&self, video_id: &str, entry: &Value) -> std::io::Result<()> {
        if !is_safe_video_id(video_id) || entry.is_null() {
            return Ok(());
        }
        let path = self.dir.join(format!("{video_id}.json"));
        write_json_atomically(&path, entry).await
    }
}

/// Romanization cache (`<videoId>.romanized.json`).
pub struct RomanizationCache {
    dir: PathBuf,
    memory: Mutex<MemoryCache>,
    max_entries: usize,
}

impl RomanizationCache {
    pub fn new(dir: impl Into<PathBuf>, max_entries: usize) -> Self {
        Self {
            dir: dir.into(),
            memory: Mutex::new(MemoryCache::default()),
            max_entries,
        }
    }

    pub async fn get(&self, video_id: &str) -> Option<Value> {
        if !is_safe_video_id(video_id) {
            return None;
        }
        if let Some(entry) = self.memory.lock().get(video_id) {
            if entry.get("timestamp").map(|v| v.is_number()).unwrap_or(false) {
                return Some(entry);
            }
            self.memory.lock().remove(video_id);
        }
        let path = self
            .dir
            .join(format!("{video_id}{ROMANIZATION_CACHE_SUFFIX}"));
        let raw = tokio::fs::read_to_string(path).await.ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        if !parsed
            .get("timestamp")
            .map(|v| v.is_number())
            .unwrap_or(false)
            || !parsed.get("data").map(|v| v.is_object()).unwrap_or(false)
        {
            return None;
        }
        let entry = serde_json::json!({
            "timestamp": parsed["timestamp"],
            "data": normalize_lyrics_data_for_cache(&parsed["data"]),
        });
        self.memory.lock().set(video_id.to_string(), entry.clone(), self.max_entries);
        Some(entry)
    }

    pub async fn set(&self, video_id: &str, data: &Value, source_hash: Option<&str>) {
        if !is_safe_video_id(video_id) {
            return;
        }
        let mut entry = serde_json::json!({
            "timestamp": number(now_ms() as f64),
            "data": normalize_lyrics_data_for_cache(data),
        });
        if let Some(hash) = source_hash {
            entry
                .as_object_mut()
                .map(|o| o.insert("sourceHash".into(), Value::String(hash.to_string())));
        }
        self.memory.lock().set(video_id.to_string(), entry.clone(), self.max_entries);
        let path = self
            .dir
            .join(format!("{video_id}{ROMANIZATION_CACHE_SUFFIX}"));
        let _ = write_json_atomically(&path, &entry).await;
    }
}

/// Translation cache (`<videoId>.translated.en.json`).
pub struct TranslationCache {
    dir: PathBuf,
    memory: Mutex<MemoryCache>,
    max_entries: usize,
}

impl TranslationCache {
    pub fn new(dir: impl Into<PathBuf>, max_entries: usize) -> Self {
        Self {
            dir: dir.into(),
            memory: Mutex::new(MemoryCache::default()),
            max_entries,
        }
    }

    pub async fn get(&self, video_id: &str) -> Option<Value> {
        if !is_safe_video_id(video_id) {
            return None;
        }
        if let Some(entry) = self.memory.lock().get(video_id) {
            if entry.get("timestamp").map(|v| v.is_number()).unwrap_or(false) {
                return Some(entry);
            }
            self.memory.lock().remove(video_id);
        }
        let path = self
            .dir
            .join(format!("{video_id}{TRANSLATION_CACHE_SUFFIX}"));
        let raw = tokio::fs::read_to_string(path).await.ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        if !parsed
            .get("timestamp")
            .map(|v| v.is_number())
            .unwrap_or(false)
            || !parsed.get("data").map(|v| v.is_object()).unwrap_or(false)
        {
            return None;
        }
        let entry = serde_json::json!({
            "timestamp": parsed["timestamp"],
            "data": parsed["data"],
        });
        self.memory.lock().set(video_id.to_string(), entry.clone(), self.max_entries);
        Some(entry)
    }

    pub async fn set(&self, video_id: &str, data: &Value, source_hash: Option<&str>) {
        if !is_safe_video_id(video_id) {
            return;
        }
        let mut entry = serde_json::json!({
            "timestamp": number(now_ms() as f64),
            "data": data,
        });
        if let Some(hash) = source_hash {
            entry
                .as_object_mut()
                .map(|o| o.insert("sourceHash".into(), Value::String(hash.to_string())));
        }
        self.memory.lock().set(video_id.to_string(), entry.clone(), self.max_entries);
        let path = self
            .dir
            .join(format!("{video_id}{TRANSLATION_CACHE_SUFFIX}"));
        let _ = write_json_atomically(&path, &entry).await;
    }
}

/// Builds a lyrics cache entry, preserving the Node field order.
pub fn lyrics_cache_entry(
    data: &Value,
    provider: &str,
    matched_candidate: Option<&str>,
) -> Value {
    let mut map = Map::new();
    map.insert("data".into(), data.clone());
    map.insert("timestamp".into(), number(now_ms() as f64));
    map.insert("provider".into(), Value::String(provider.to_string()));
    map.insert(
        "matchedCandidate".into(),
        matched_candidate
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null),
    );
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_pretty_json_with_trailing_newline() {
        let dir = std::env::temp_dir().join(format!("lyrics-cache-test-{}", now_ms()));
        let cache = LyricsCache::new(&dir);
        cache.init().await.unwrap();
        let entry = serde_json::json!({"data": {"syncedLyrics": "[00:01.00] x"}, "timestamp": 1, "provider": "lrclib", "matchedCandidate": null});
        cache.save("abc", &entry).await.unwrap();
        let raw = tokio::fs::read_to_string(dir.join("abc.json")).await.unwrap();
        assert!(raw.ends_with('\n'));
        assert!(raw.contains("  \"data\""));
        let loaded = cache.load("abc").await.unwrap();
        assert_eq!(loaded["provider"], "lrclib");
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn rejects_path_traversal_ids() {
        let dir = std::env::temp_dir().join(format!("lyrics-cache-test2-{}", now_ms()));
        let cache = LyricsCache::new(&dir);
        assert!(cache.save("../escape", &serde_json::json!({"timestamp": 1})).await.is_ok());
        assert!(!dir.join("..").join("escape.json").exists());
        assert!(cache.load("../escape").await.is_none());
    }
}
