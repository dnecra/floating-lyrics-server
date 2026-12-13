//! Language detection and Japanese/Chinese/Korean romanization.
//!
//! Heavy dependencies are isolated behind cargo features so the crate can be
//! built without them; the server enables `ja` and `zh`:
//! - `ja`: lindera + IPADIC (dictionary embedded at build time)
//! - `zh`: lindera + CC-CEDICT and the `pinyin` crate
//! - `detect`: lingua
//!
//! Korean romanization is implemented in-tree and always available.

pub mod detect;
pub mod ja;
pub mod ko;
pub mod zh;

use lyrics_core::romanization::Romanizer;

/// Default backend wiring whatever features are enabled.
#[derive(Debug, Default, Clone, Copy)]
pub struct RomanizeEngine;

impl Romanizer for RomanizeEngine {
    fn detect_language(&self, text: &str) -> Option<String> {
        detect::detect(text)
    }

    fn romanize_japanese(&self, text: &str) -> Option<String> {
        ja::romanize(text)
    }

    fn romanize_korean(&self, text: &str) -> Option<String> {
        ko::romanize(text)
    }

    fn romanize_chinese(&self, text: &str) -> Option<String> {
        zh::romanize(text)
    }
}

/// Convenience constructor for the server.
pub fn engine() -> RomanizeEngine {
    RomanizeEngine
}

/// Lists the romanization backends compiled into this build.
pub fn enabled_features() -> Vec<&'static str> {
    let mut features = Vec::new();
    if cfg!(feature = "ja") {
        features.push("japanese(lindera+ipadic)");
    }
    if cfg!(feature = "zh") {
        features.push("chinese(lindera+cc-cedict)");
    }
    features.push("korean(in-tree)");
    if cfg!(feature = "detect") {
        features.push("language-detection(lingua)");
    }
    features
}

#[cfg(test)]
mod tests {
    use lyrics_core::romanization::Romanizer;

    #[test]
    fn korean_is_available_by_default() {
        let engine = super::engine();
        let out = engine.romanize_korean("안녕하세요").unwrap_or_default();
        assert!(!out.is_empty());
    }
}
