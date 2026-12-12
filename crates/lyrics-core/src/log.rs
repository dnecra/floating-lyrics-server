//! Small coloured logger with duplicate suppression, ported from `lib/logger.js`.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const INFO: &str = "\x1b[36m";
const SUCCESS: &str = "\x1b[32m";
const WARN: &str = "\x1b[33m";
const ERROR: &str = "\x1b[31m";
const ACTION: &str = "\x1b[35m";

fn color_for(level: &str) -> &'static str {
    match level {
        "success" => SUCCESS,
        "warn" => WARN,
        "error" => ERROR,
        "action" => ACTION,
        "dim" => DIM,
        _ => INFO,
    }
}

/// `logEvent(level, tag, message)`.
pub fn log_event(level: &str, tag: &str, message: &str) {
    println!("{}[{}]{RESET} {}", color_for(level), tag, message);
}

struct LogOnceState {
    recent: HashMap<String, i64>,
    ttl: i64,
    max_keys: usize,
}

fn log_once_state() -> &'static Mutex<LogOnceState> {
    static STATE: OnceLock<Mutex<LogOnceState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let ttl = std::env::var("LOG_REPEAT_TTL")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(60_000);
        let max_keys = std::env::var("MAX_RECENT_LOG_KEYS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(5000);
        Mutex::new(LogOnceState {
            recent: HashMap::new(),
            ttl,
            max_keys,
        })
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `logOnce(tag, message, ttl)`.
pub fn log_once(tag: &str, message: &str) {
    let mut state = log_once_state().lock();
    let key = format!("{tag}|{message}");
    let now = now_ms();
    let last = *state.recent.get(&key).unwrap_or(&0);
    if now - last < state.ttl {
        return;
    }
    state.recent.insert(key, now);
    if state.recent.len() > state.max_keys {
        let ttl = state.ttl;
        state.recent.retain(|_, ts| now - *ts <= ttl);
        if state.recent.len() > state.max_keys {
            let overflow = state.recent.len() - state.max_keys;
            let keys: Vec<String> = state.recent.keys().take(overflow).cloned().collect();
            for key in keys {
                state.recent.remove(&key);
            }
        }
    }
    drop(state);
    log_event("info", tag, message);
}
