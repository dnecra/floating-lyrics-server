//! Language detection.
//!
//! With the `detect` feature this uses lingua, restricted to a useful set of
//! languages. Without it, detection is unavailable and the caller falls back
//! to script heuristics.

/// Detects a language and returns an ISO 639-1 code, or `None`.
pub fn detect(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    // No letters at all (e.g. "La la la") -> nothing to detect.
    if !trimmed.chars().any(|c| c.is_alphabetic()) {
        return None;
    }

    #[cfg(feature = "detect")]
    {
        lingua_impl(trimmed)
    }
    #[cfg(not(feature = "detect"))]
    {
        None
    }
}

#[cfg(feature = "detect")]
fn lingua_impl(text: &str) -> Option<String> {
    use lingua::{Language, LanguageDetector, LanguageDetectorBuilder};

    static DETECTOR: std::sync::OnceLock<LanguageDetector> = std::sync::OnceLock::new();

    // Keep in step with the `lingua` features in Cargo.toml.
    let languages = [
        Language::English,
        Language::Japanese,
        Language::Korean,
        Language::Chinese,
        Language::Spanish,
        Language::French,
        Language::German,
        Language::Italian,
        Language::Portuguese,
        Language::Dutch,
        Language::Russian,
        Language::Hindi,
        Language::Indonesian,
        Language::Polish,
        Language::Turkish,
        Language::Vietnamese,
        Language::Thai,
        Language::Arabic,
        Language::Swedish,
        Language::Tagalog,
    ];
    DETECTOR
        .get_or_init(|| LanguageDetectorBuilder::from_languages(&languages).build())
        .detect_language_of(text)
        .map(|language| language_code(language).to_string())
}

#[cfg(feature = "detect")]
// The `_` arm is unreachable only while no extra lingua features are enabled.
#[allow(unreachable_patterns)]
fn language_code(language: lingua::Language) -> &'static str {
    use lingua::Language;
    match language {
        Language::Arabic => "ar",
        Language::Chinese => "zh",
        Language::Dutch => "nl",
        Language::English => "en",
        Language::French => "fr",
        Language::German => "de",
        Language::Hindi => "hi",
        Language::Indonesian => "id",
        Language::Italian => "it",
        Language::Japanese => "ja",
        Language::Korean => "ko",
        Language::Polish => "pl",
        Language::Portuguese => "pt",
        Language::Russian => "ru",
        Language::Spanish => "es",
        Language::Swedish => "sv",
        Language::Tagalog => "tl",
        Language::Thai => "th",
        Language::Turkish => "tr",
        Language::Vietnamese => "vi",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_and_symbols_are_none() {
        assert_eq!(super::detect(""), None);
        assert_eq!(super::detect("♪ ♫"), None);
    }
}
