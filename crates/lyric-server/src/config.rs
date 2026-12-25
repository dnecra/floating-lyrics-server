//! Environment configuration for `lyric-server`.

use std::path::{Path, PathBuf};

pub use lyrics_api::ImageProxyConfig;

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn env_usize_or(name: &str, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(fallback)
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
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    for rel in ["client/build", "../../client/build"] {
        let candidate = cwd.join(rel);
        if candidate.join("lyrics").is_dir() {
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
        let port = env_usize_or("PORT", 1312).min(u16::MAX as usize) as u16;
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
            env_usize_or("TRANSLATION_INMEMORY_MAX_ENTRIES", 300);
        let romanization_inmemory_max_entries =
            env_usize_or("ROMANIZATION_INMEMORY_MAX_ENTRIES", 300);
        let lyrics_inmemory_max_entries = env_usize_or("LYRICS_INMEMORY_MAX_ENTRIES", 300);
        let smtc_source = env_string("SMTC_SOURCE");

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
