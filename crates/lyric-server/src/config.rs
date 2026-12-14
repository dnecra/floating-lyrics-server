//! Environment configuration with the same names/defaults as the Node server.

use std::path::{Path, PathBuf};

use lyrics_core::js;

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn js_number_strict(raw: &str) -> f64 {
    let text = raw.trim();
    if text.is_empty() {
        return 0.0;
    }
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("0x") {
        return i64::from_str_radix(rest, 16).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    if let Some(rest) = lower.strip_prefix("0o") {
        return i64::from_str_radix(rest, 8).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    if let Some(rest) = lower.strip_prefix("0b") {
        return i64::from_str_radix(rest, 2).map(|v| v as f64).unwrap_or(f64::NAN);
    }
    if lower == "infinity" || lower == "+infinity" {
        return f64::INFINITY;
    }
    if lower == "-infinity" {
        return f64::NEG_INFINITY;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

fn env_number_or(name: &str, fallback: f64) -> f64 {
    match std::env::var(name) {
        Ok(raw) => {
            let value = js_number_strict(&raw);
            if value.is_finite() && value != 0.0 {
                value
            } else {
                fallback
            }
        }
        Err(_) => fallback,
    }
}

fn env_parse_int_or(name: &str, fallback: i64) -> i64 {
    match std::env::var(name) {
        Ok(raw) => js::js_parse_int(&raw, 10).unwrap_or(fallback),
        Err(_) => fallback,
    }
}

#[derive(Debug, Clone)]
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

impl ImageProxyConfig {
    pub fn from_env() -> Self {
        let mut config = Self::default();
        config.cache_ttl_ms = env_parse_int_or("IMAGE_CACHE_TTL_MS", config.cache_ttl_ms);
        config.max_size_bytes =
            env_parse_int_or("IMAGE_MAX_SIZE_BYTES", config.max_size_bytes as i64).max(0) as usize;
        config.cache_max_entries =
            env_parse_int_or("IMAGE_CACHE_MAX_ENTRIES", config.cache_max_entries as i64).max(0) as usize;
        config.cache_max_memory_bytes =
            env_parse_int_or("IMAGE_CACHE_MAX_MEMORY_BYTES", config.cache_max_memory_bytes as i64)
                .max(0) as usize;
        config.cleanup_interval_ms = env_parse_int_or(
            "IMAGE_CACHE_CLEANUP_INTERVAL_MS",
            config.cleanup_interval_ms as i64,
        )
        .max(0) as u64;
        config.block_private_ranges = std::env::var("IMAGE_PROXY_BLOCK_PRIVATE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        config
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub host: String,
    pub public_dir: PathBuf,
    pub lyrics_dir: PathBuf,
    pub image: ImageProxyConfig,
    pub lrc_red_base_url: String,
    pub lrclib_base_url: String,
    pub translate_base_url: String,
    pub smtc_source: Option<String>,
    pub translation_inmemory_max_entries: usize,
    pub romanization_inmemory_max_entries: usize,
    pub lyrics_inmemory_max_entries: usize,
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_public_dir() -> PathBuf {
    let base = exe_dir();
    let first = base.join("lyric-client");
    if first.is_dir() {
        return first;
    }
    let second = base.join("..").join("lyric-client");
    if second.is_dir() {
        return second;
    }
    // Development fallback: the client's build output inside this repo
    // (works when run from the repo root or from crates/lyric-server).
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    for rel in ["client/build/lyrics", "../../client/build/lyrics"] {
        let candidate = cwd.join(rel);
        if candidate.is_dir() {
            return candidate;
        }
    }
    first
}

fn default_lyrics_dir() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from("C:/tmp/lyrics")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir().join("lyrics")
    }
}

impl Config {
    pub fn from_env() -> Self {
        let port = env_number_or("PORT", 1312.0) as u16;
        let public_dir = crate::static_files::absolute_dir(
            &env_string("PUBLIC_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(default_public_dir),
        );
        let lyrics_dir = crate::static_files::absolute_dir(
            &env_string("LYRICS_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(default_lyrics_dir),
        );
        let lrc_red_base_url =
            env_string("LRC_RED_BASE_URL").unwrap_or_else(|| "https://lrc.red".to_string());
        let lrclib_base_url =
            env_string("LRCLIB_BASE_URL").unwrap_or_else(|| "https://lrclib.net".to_string());
        let translate_base_url = env_string("TRANSLATE_BASE_URL")
            .unwrap_or_else(|| "https://translate.googleapis.com/translate_a".to_string());
        let translation_inmemory_max_entries =
            env_number_or("TRANSLATION_INMEMORY_MAX_ENTRIES", 300.0).max(0.0) as usize;
        let romanization_inmemory_max_entries =
            env_number_or("ROMANIZATION_INMEMORY_MAX_ENTRIES", 300.0).max(0.0) as usize;
        let lyrics_inmemory_max_entries =
            env_number_or("LYRICS_INMEMORY_MAX_ENTRIES", 300.0).max(0.0) as usize;
        // Accepted and ignored for compatibility.
        for ignored in [
            "ROMANIZATION_IDLE_UNLOAD_MS",
            "ROMANIZATION_UNLOAD_IMMEDIATELY",
            "ROMANIZATION_FORCE_GC_AFTER_UNLOAD",
            "SMTC_HELPER_PATH",
            "SMTC_MIN_ARTWORK_PX",
            "LYRICS_CACHE_HIT_TTL",
            "MAX_RECENT_LYRICS_CACHE_HITS",
        ] {
            if std::env::var(ignored).is_ok() {
                lyrics_core::log::log_event(
                    "warn",
                    "CONFIG",
                    &format!("{ignored} is accepted but has no effect in the Rust server"),
                );
            }
        }
        let smtc_source = std::env::var("SMTC_SOURCE").ok().filter(|v| !v.trim().is_empty());
        Self {
            port,
            host: env_string("HOST").unwrap_or_else(|| "0.0.0.0".to_string()),
            public_dir,
            lyrics_dir,
            image: ImageProxyConfig::from_env(),
            lrc_red_base_url,
            lrclib_base_url,
            translate_base_url,
            smtc_source,
            translation_inmemory_max_entries,
            romanization_inmemory_max_entries,
            lyrics_inmemory_max_entries,
        }
    }
}
