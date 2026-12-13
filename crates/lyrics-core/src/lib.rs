//! Core lyrics logic shared by the server: text helpers, LRC handling,
//! matching, providers, caches and the fetch pipeline.

pub mod cache;
pub mod js;
pub mod language;
pub mod log;
pub mod lrc;
pub mod lrclib;
pub mod matching;
pub mod musixmatch;
pub mod pipeline;
pub mod romanization;
pub mod text;
pub mod track_match;
pub mod translation;
pub mod video_id;

pub use js::{js_parse_float, js_parse_int, js_sort_by};
pub use text::{jaro_winkler, normalize_excluded_language_codes};
