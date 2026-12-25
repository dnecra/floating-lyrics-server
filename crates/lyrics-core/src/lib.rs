//! Core lyrics logic shared by the server: text helpers, LRC handling,
//! matching, providers, caches and the fetch pipeline.

pub mod cache;
pub mod language;
pub mod log;
pub mod lrc;
pub mod lrc_red;
pub mod lrclib;
pub mod matching;
pub mod pipeline;
pub mod romanization;
pub mod text;
pub mod track_match;
pub mod translation;
pub mod video_id;

pub use text::normalize_excluded_language_codes;
