//! Console logger: levels, aligned tags, optional colour and duplicate
//! suppression. Ported from `lib/logger.js` and extended with filtering.
//!
//! Environment:
//! - `LOG_LEVEL`: `debug`, `info` (default), `warn`, `error` or `off`
//! - `LOG_TAGS`: comma-separated tag allowlist (prefix match, e.g. `lyrics,smtc`)
//! - `NO_COLOR`: disable ANSI colour (colour is also off when stdout is not a terminal)
//! - `LOG_REPEAT_TTL` / `MAX_RECENT_LOG_KEYS`: controls for [`log_once`]

use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::OnceLock;

use parking_lot::Mutex;

/// Width of the tag column; the longest tag in the server is `LYRICS-CACHE`.
const TAG_WIDTH: usize = 12;
/// Visible characters before the message: `HH:MM:SS` + space + symbol + space
/// + tag column + space.
const PREFIX_WIDTH: usize = 8 + 1 + 1 + 1 + TAG_WIDTH + 1;

/// Severity and presentation of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Success,
    Warn,
    Error,
    Action,
}

impl Level {
    fn parse(value: &str) -> Option<Level> {
        match value.trim().to_ascii_lowercase().as_str() {
            "debug" | "dim" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "success" => Some(Level::Success),
            "warn" | "warning" => Some(Level::Warn),
            "error" => Some(Level::Error),
            "action" => Some(Level::Action),
            _ => None,
        }
    }

    fn severity(self) -> u8 {
        match self {
            Level::Debug => 0,
            Level::Info | Level::Success | Level::Action => 1,
            Level::Warn => 2,
            Level::Error => 3,
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Level::Debug => "·",
            Level::Info => "•",
            Level::Success => "✓",
            Level::Warn => "!",
            Level::Error => "✗",
            Level::Action => "→",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Level::Debug => "\x1b[2m",
            Level::Info => "\x1b[36m",
            Level::Success => "\x1b[32m",
            Level::Warn => "\x1b[33m",
            Level::Error => "\x1b[31m",
            Level::Action => "\x1b[35m",
        }
    }
}

struct Filter {
    min_severity: u8,
    tags: Vec<String>,
}

fn filter() -> &'static Filter {
    static FILTER: OnceLock<Filter> = OnceLock::new();
    FILTER.get_or_init(|| {
        let raw = std::env::var("LOG_LEVEL").unwrap_or_default();
        let min_severity = if raw.trim().eq_ignore_ascii_case("off") {
            4
        } else {
            match Level::parse(&raw) {
                Some(Level::Debug) => 0,
                Some(Level::Warn) => 2,
                Some(Level::Error) => 3,
                _ => 1,
            }
        };
        let tags = std::env::var("LOG_TAGS")
            .map(|value| {
                value
                    .split(',')
                    .map(|tag| tag.trim().to_ascii_lowercase())
                    .filter(|tag| !tag.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Filter { min_severity, tags }
    })
}

/// Whether a line at `level` for `tag` would be printed.
pub fn enabled(level: Level, tag: &str) -> bool {
    let filter = filter();
    if level.severity() < filter.min_severity {
        return false;
    }
    filter.tags.is_empty() || filter.tags.iter().any(|allowed| tag.to_ascii_lowercase().starts_with(allowed.as_str()))
}

fn color_enabled() -> bool {
    static COLOR: OnceLock<bool> = OnceLock::new();
    *COLOR.get_or_init(|| {
        if std::env::var_os("NO_COLOR").is_some() {
            return false;
        }
        std::io::stdout().is_terminal()
    })
}

#[cfg(windows)]
fn local_hms() -> Option<(u64, u64, u64)> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(system_time: *mut SystemTime);
    }
    let mut time = SystemTime::default();
    // SAFETY: GetLocalTime only writes into the caller-provided SYSTEMTIME.
    unsafe { GetLocalTime(&mut time) };
    Some((time.hour as u64, time.minute as u64, time.second as u64))
}

#[cfg(not(windows))]
fn local_hms() -> Option<(u64, u64, u64)> {
    None
}

fn timestamp() -> String {
    let (hours, minutes, seconds) = local_hms().unwrap_or_else(|| {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        ((secs / 3600) % 24, (secs / 60) % 60, secs % 60)
    });
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// Formats one line; separated from IO so it can be tested deterministically.
fn format_line_at(level: Level, tag: &str, message: &str, stamp: &str, color: bool) -> String {
    let tag_cell = format!("{tag:<width$}", width = TAG_WIDTH);
    let message = message.replace('\n', format!("\n{}", " ".repeat(PREFIX_WIDTH)).as_str());
    if !color {
        return format!("{stamp} {} {tag_cell} {message}", level.symbol());
    }
    let painted_tag = format!("{}{tag_cell}\x1b[0m", level.color());
    let painted_message = if level == Level::Error {
        format!("\x1b[31m{message}\x1b[0m")
    } else {
        message
    };
    format!(
        "\x1b[2m{stamp}\x1b[0m {}{} {painted_tag} {painted_message}",
        level.color(),
        level.symbol()
    )
}

fn console_ready() {
    static READY: OnceLock<()> = OnceLock::new();
    READY.get_or_init(|| {
        #[cfg(windows)]
        if std::io::stdout().is_terminal() {
            #[link(name = "kernel32")]
            extern "system" {
                fn SetConsoleOutputCP(code_page: u32) -> i32;
            }
            // SAFETY: plain console API call; 65001 is the UTF-8 code page.
            unsafe {
                SetConsoleOutputCP(65001);
            }
        }
    });
}

/// `logEvent(level, tag, message)`.
pub fn log_event(level: &str, tag: &str, message: &str) {
    log(Level::parse(level).unwrap_or(Level::Info), tag, message);
}

/// Logs at an explicit level.
pub fn log(level: Level, tag: &str, message: &str) {
    if !enabled(level, tag) {
        return;
    }
    console_ready();
    println!(
        "{}",
        format_line_at(level, tag, message, &timestamp(), color_enabled())
    );
}

/// Logs at debug level; hidden unless `LOG_LEVEL=debug`.
pub fn log_debug(tag: &str, message: &str) {
    log(Level::Debug, tag, message);
}

/// Whether debug lines for `tag` are currently shown.
pub fn debug_enabled(tag: &str) -> bool {
    enabled(Level::Debug, tag)
}

/// Logs a compact summary block: a header line followed by aligned facts.
pub fn log_block(tag: &str, title: &str, facts: &[(&str, String)]) {
    if !enabled(Level::Info, tag) {
        return;
    }
    console_ready();
    let stamp = timestamp();
    let color = color_enabled();
    let paint = |code: &str, text: &str| -> String {
        if color {
            format!("{code}{text}\x1b[0m")
        } else {
            text.to_string()
        }
    };
    let tag_cell = format!("{tag:<width$}", width = TAG_WIDTH);
    let mut lines = vec![format!(
        "{} {} {} ┌ {title}",
        paint("\x1b[2m", &stamp),
        paint(Level::Success.color(), Level::Success.symbol()),
        paint(Level::Success.color(), &tag_cell),
    )];
    let indent = " ".repeat(PREFIX_WIDTH);
    for (key, value) in facts {
        lines.push(format!(
            "{indent}{} {:<10} {value}",
            paint("\x1b[2m", "│"),
            key
        ));
    }
    lines.push(format!("{indent}{}", paint("\x1b[2m", "└")));
    println!("{}", lines.join("\n"));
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

/// `logOnce(tag, message, ttl)`: info line suppressed for repeats within the TTL.
pub fn log_once(tag: &str, message: &str) {
    if !enabled(Level::Info, tag) {
        return;
    }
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
    log(Level::Info, tag, message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels() {
        assert_eq!(Level::parse("warn"), Some(Level::Warn));
        assert_eq!(Level::parse(" SUCCESS "), Some(Level::Success));
        assert_eq!(Level::parse("dim"), Some(Level::Debug));
        assert_eq!(Level::parse("nonsense"), None);
    }

    #[test]
    fn formats_aligned_plain_lines() {
        let line = format_line_at(Level::Info, "SMTC", "Now playing", "12:00:00", false);
        assert_eq!(line, "12:00:00 • SMTC         Now playing");
    }

    #[test]
    fn indents_multiline_messages() {
        let line = format_line_at(Level::Warn, "LYRICS", "first\nsecond", "12:00:00", false);
        assert!(line.ends_with(&format!("first\n{}second", " ".repeat(PREFIX_WIDTH))));
    }
}
