//! Lightweight structured logging facade backed by `tracing`, with
//! duplicate suppression (`log_once`) and aligned startup blocks.
//!
//! Environment:
//! - `LOG_LEVEL`: `debug`, `info` (default), `warn`, `error` or `off`
//! - `LOG_TAGS`: comma-separated tag allowlist (prefix match, e.g. `lyrics,smtc`)
//! - `LOG_REPEAT_TTL` / `MAX_RECENT_LOG_KEYS`: controls for [`log_once`]

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Success = 10,
    Action = 11,
    Warn = 20,
    Error = 30,
}

impl Level {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "debug" | "dim" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "success" => Some(Self::Success),
            "action" => Some(Self::Action),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Debug => 0,
            Self::Info | Self::Success | Self::Action => 1,
            Self::Warn => 2,
            Self::Error => 3,
        }
    }
}

struct Settings {
    min_rank: u8,
    tags: Option<Vec<String>>,
    repeat_ttl_ms: i64,
    max_recent_keys: usize,
}

fn env_i64(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(default)
}

fn settings() -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let min_rank = match std::env::var("LOG_LEVEL").ok().as_deref().map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("none") => 4,
            Some(v) => Level::parse(v).map(Level::rank).unwrap_or(1),
            None => 1,
        };
        let tags = std::env::var("LOG_TAGS").ok().and_then(|raw| {
            let list: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect();
            (!list.is_empty()).then_some(list)
        });
        Settings {
            min_rank,
            tags,
            repeat_ttl_ms: env_i64("LOG_REPEAT_TTL", 15_000),
            max_recent_keys: env_i64("MAX_RECENT_LOG_KEYS", 200) as usize,
        }
    })
}

fn allows(level: Level, tag: &str) -> bool {
    let cfg = settings();
    if level.rank() < cfg.min_rank {
        return false;
    }
    if let Some(allowlist) = &cfg.tags {
        let upper = tag.to_ascii_uppercase();
        if !allowlist.iter().any(|prefix| upper.starts_with(prefix)) {
            return false;
        }
    }
    true
}

pub fn debug_enabled(tag: &str) -> bool {
    allows(Level::Debug, tag)
}

pub fn log_event(level: &str, tag: &str, message: &str) {
    let parsed = Level::parse(level).unwrap_or(Level::Info);
    if !allows(parsed, tag) {
        return;
    }
    match parsed {
        Level::Debug => tracing::debug!("[{tag}] {message}"),
        Level::Info | Level::Success | Level::Action => tracing::info!("[{tag}] {message}"),
        Level::Warn => tracing::warn!("[{tag}] {message}"),
        Level::Error => tracing::error!("[{tag}] {message}"),
    }
}

pub fn log_debug(tag: &str, message: &str) {
    log_event("debug", tag, message);
}

pub fn log_once(tag: &str, message: &str) {
    if !allows(Level::Info, tag) {
        return;
    }
    static RECENT: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    let recent = RECENT.get_or_init(|| Mutex::new(HashMap::new()));
    let key = format!("{tag}:{message}");
    let now = crate::cache::now_ms();
    let cfg = settings();
    {
        let mut map = recent.lock();
        if let Some(&last) = map.get(&key) {
            if now - last < cfg.repeat_ttl_ms {
                return;
            }
        }
        map.insert(key, now);
        if map.len() > cfg.max_recent_keys {
            map.retain(|_, ts| now - *ts < cfg.repeat_ttl_ms);
        }
    }
    tracing::info!("[{tag}] {message}");
}

pub fn log_block(tag: &str, title: &str, rows: &[(&str, String)]) {
    if !allows(Level::Info, tag) {
        return;
    }
    let width = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let mut out = format!("[{tag}] {title}");
    for (k, v) in rows {
        out.push_str(&format!("\n  {k:<width$}  {v}"));
    }
    tracing::info!("{out}");
}
