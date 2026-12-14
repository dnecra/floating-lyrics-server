//! Language heuristics for translation delivery.

use std::collections::HashMap;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js;
use crate::lrc::{normalize_lyrics_data_for_cache, parse_synced_lyrics_for_romanization};
use crate::romanization::{is_romanizable_lyrics_data, Romanizer};
use crate::text::{has_chinese, has_japanese, has_korean, normalize_excluded_language_codes};

pub fn is_eligible_translation_line(text: &str) -> bool {
    let normalized = text.trim();
    if normalized.is_empty() {
        return false;
    }
    if normalized.contains('\u{266A}') || normalized.contains('\u{266B}') {
        return false;
    }
    true
}

fn non_ascii_latin() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\u{00C0}-\u{024F}]").expect("valid latin regex"))
}

fn strong_patterns() -> &'static [Regex] {
    static RE: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        [
            r"(?-u:\b)(?:cariño|corazon|corazón|solo|sola|pienso|sueño|sueno|hecho|realidad|pero|juntos|junto|mundo|tiempo|pasando)(?-u:\b)",
            r"(?-u:\b)(?:oye|hola|adios|adiós|gracias|por favor|te quiero|mi amor|mi vida)(?-u:\b)",
            r"(?-u:\b)(?:el|la|los|las|un|una|unos|unas|del|al|que|de|en|con|sin|para|por|como|cuando|donde|porque)(?-u:\b)",
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("valid strong pattern"))
        .collect()
    })
}

/// `hasStrongNonEnglishLatinSignal(text)`.
pub fn has_strong_non_english_latin_signal(text: &str) -> bool {
    let normalized = format!(" {} ", text.to_lowercase());
    if normalized.trim().is_empty() {
        return false;
    }
    if non_ascii_latin().is_match(&normalized) {
        return true;
    }
    let mut strong_matches = 0usize;
    for pattern in strong_patterns() {
        strong_matches += pattern.find_iter(&normalized).count();
        if strong_matches >= 3 {
            return true;
        }
    }
    false
}

/// `shouldTranslateLyricLine(text)`.
pub fn should_translate_lyric_line(romanizer: &dyn Romanizer, text: &str) -> bool {
    let normalized = text.trim();
    if !is_eligible_translation_line(normalized) {
        return false;
    }
    if has_japanese(normalized) || has_korean(normalized) || has_chinese(normalized) {
        return true;
    }
    if has_strong_non_english_latin_signal(normalized) {
        return true;
    }
    let detected = romanizer
        .detect_language(normalized)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if detected.is_empty() {
        return false;
    }
    !matches!(detected.as_str(), "en" | "eng")
}

/// Picks the lines worth translating from a whole song.
///
/// Same rules as [`should_translate_lyric_line`], except that when English is
/// the majority language a Latin-script line is only kept if its detected
/// language also appears on another line. Short English lines are often
/// misdetected as some other language, and sending them would translate
/// English lyrics.
pub fn select_translatable_lines(romanizer: &dyn Romanizer, lines: &[String]) -> Vec<bool> {
    let detected: Vec<Option<String>> = lines
        .iter()
        .map(|line| {
            romanizer
                .detect_language(line.trim())
                .map(|language| language.trim().to_lowercase())
        })
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for language in detected.iter().flatten() {
        *counts.entry(language.clone()).or_default() += 1;
    }
    let english = counts.get("en").copied().unwrap_or(0) + counts.get("eng").copied().unwrap_or(0);
    let mostly_english = english * 2 > lines.len();

    lines
        .iter()
        .zip(&detected)
        .map(|(line, language)| {
            let normalized = line.trim();
            if !is_eligible_translation_line(normalized) {
                return false;
            }
            if has_japanese(normalized) || has_korean(normalized) || has_chinese(normalized) {
                return true;
            }
            if has_strong_non_english_latin_signal(normalized) {
                return true;
            }
            match language.as_deref() {
                Some(lang) if !matches!(lang, "" | "en" | "eng") => {
                    let count = counts.get(lang).copied().unwrap_or(0);
                    count >= 2 || !mostly_english
                }
                _ => false,
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct LanguageAnalysis {
    pub detected_language: String,
    pub detection_counts: Vec<(String, u64)>,
    pub eligible_line_count: usize,
    pub is_likely_non_english: bool,
    pub is_romanizable: bool,
}

impl LanguageAnalysis {
    fn empty(is_romanizable: bool) -> Self {
        Self {
            detected_language: String::new(),
            detection_counts: Vec::new(),
            eligible_line_count: 0,
            is_likely_non_english: false,
            is_romanizable,
        }
    }

    pub fn detection_counts_json(&self) -> Value {
        let mut map = Map::new();
        for (lang, count) in &self.detection_counts {
            map.insert(lang.clone(), Value::Number((*count).into()));
        }
        Value::Object(map)
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `analyzeLyricsLanguage(data)`.
pub fn analyze_lyrics_language(romanizer: &dyn Romanizer, data: &Value) -> LanguageAnalysis {
    let normalized = normalize_lyrics_data_for_cache(data);
    let synced_lines = parse_synced_lyrics_for_romanization(normalized.get("syncedLyrics"));
    let is_romanizable = is_romanizable_lyrics_data(data);
    if synced_lines.is_empty() {
        return LanguageAnalysis::empty(is_romanizable);
    }
    let eligible_lines: Vec<String> = synced_lines
        .iter()
        .map(|line| line.text.trim().to_string())
        .filter(|text| is_eligible_translation_line(text))
        .filter(|text| !text.is_empty())
        .collect();
    if eligible_lines.is_empty() {
        return LanguageAnalysis::empty(is_romanizable);
    }

    const MAX_CHUNK_LENGTH: usize = 1200;
    let mut chunks: Vec<String> = Vec::new();
    let mut current_chunk = String::new();
    for line in &eligible_lines {
        let candidate = if current_chunk.is_empty() {
            line.clone()
        } else {
            format!("{current_chunk}\n{line}")
        };
        if utf16_len(&candidate) > MAX_CHUNK_LENGTH && !current_chunk.is_empty() {
            chunks.push(std::mem::take(&mut current_chunk));
            current_chunk = line.clone();
            continue;
        }
        current_chunk = candidate;
    }
    if !current_chunk.is_empty() {
        chunks.push(current_chunk);
    }

    let mut detection_counts: Vec<(String, u64)> = Vec::new();
    let mut add_count = |lang: String| {
        if let Some(entry) = detection_counts.iter_mut().find(|(l, _)| *l == lang) {
            entry.1 += 1;
        } else {
            detection_counts.push((lang, 1));
        }
    };
    for chunk in &chunks {
        let detected = romanizer
            .detect_language(chunk)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if detected.is_empty() {
            continue;
        }
        add_count(detected);
    }

    let full_text = eligible_lines.join("\n").trim().to_string();
    let fallback_detected = romanizer
        .detect_language(&full_text)
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if !fallback_detected.is_empty() && detection_counts.is_empty() {
        detection_counts.push((fallback_detected.clone(), 1));
    }

    let mut top_lang = fallback_detected.clone();
    let mut top_count = 0u64;
    for (lang, count) in &detection_counts {
        if *count > top_count {
            top_lang = lang.clone();
            top_count = *count;
        }
    }

    let has_latin_signal = eligible_lines
        .iter()
        .any(|line| has_strong_non_english_latin_signal(line));
    let has_cjk_signal = eligible_lines
        .iter()
        .any(|line| has_japanese(line) || has_korean(line) || has_chinese(line));

    LanguageAnalysis {
        is_likely_non_english: has_latin_signal
            || has_cjk_signal
            || (!top_lang.is_empty() && !matches!(top_lang.as_str(), "en" | "eng")),
        detected_language: top_lang,
        detection_counts,
        eligible_line_count: eligible_lines.len(),
        is_romanizable,
    }
}

#[derive(Debug, Clone)]
pub struct TranslationLanguageMeta {
    pub detected_language: String,
    pub detection_counts: Vec<(String, u64)>,
    pub eligible_line_count: usize,
    pub is_likely_non_english: bool,
    pub excluded_languages: Vec<String>,
    pub is_excluded: bool,
    pub force_translate: bool,
}

impl TranslationLanguageMeta {
    /// Applies the language reported by the translation service.
    pub fn set_detected_language(&mut self, language: &str) {
        self.detected_language = language.to_string();
        self.detection_counts = vec![(language.to_string(), 1)];
        self.is_likely_non_english |= !matches!(language, "en" | "eng");
        self.is_excluded = self.excluded_languages.iter().any(|l| l == language);
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "detectedLanguage".into(),
            Value::String(self.detected_language.clone()),
        );
        let mut counts = Map::new();
        for (lang, count) in &self.detection_counts {
            counts.insert(lang.clone(), Value::Number((*count).into()));
        }
        map.insert("detectionCounts".into(), Value::Object(counts));
        map.insert(
            "eligibleLineCount".into(),
            Value::Number((self.eligible_line_count as u64).into()),
        );
        map.insert(
            "isLikelyNonEnglish".into(),
            Value::Bool(self.is_likely_non_english),
        );
        map.insert(
            "excludedLanguages".into(),
            Value::Array(
                self.excluded_languages
                    .iter()
                    .map(|l| Value::String(l.clone()))
                    .collect(),
            ),
        );
        map.insert("isExcluded".into(), Value::Bool(self.is_excluded));
        map.insert("forceTranslate".into(), Value::Bool(self.force_translate));
        Value::Object(map)
    }
}

/// `getTranslationLanguageMeta(data, excludedLanguages)`.
pub fn get_translation_language_meta(
    romanizer: &dyn Romanizer,
    data: &Value,
    excluded_languages: &[String],
) -> TranslationLanguageMeta {
    let excluded = normalize_excluded_language_codes(Some(&Value::Array(
        excluded_languages
            .iter()
            .map(|l| Value::String(l.clone()))
            .collect(),
    )));
    let analysis = analyze_lyrics_language(romanizer, data);
    let detected_language = analysis.detected_language.clone();
    let is_excluded = !detected_language.is_empty() && excluded.contains(&detected_language);
    TranslationLanguageMeta {
        force_translate: analysis.is_romanizable,
        detected_language,
        detection_counts: analysis.detection_counts,
        eligible_line_count: analysis.eligible_line_count,
        is_likely_non_english: analysis.is_likely_non_english,
        excluded_languages: excluded,
        is_excluded,
    }
}

/// `isEligibleTranslationLine` exposed for the pipeline.
pub fn non_empty_eligible(text: &str) -> bool {
    is_eligible_translation_line(text)
}

/// Small helper mirroring JS truthiness of an optional field.
pub fn optional_truthy(value: Option<&Value>) -> bool {
    value.map(js::js_truthy).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romanization::NoopRomanizer;
    use serde_json::json;

    #[test]
    fn cjk_lines_are_translatable() {
        assert!(should_translate_lyric_line(&NoopRomanizer, "こんにちは"));
        assert!(should_translate_lyric_line(&NoopRomanizer, "안녕하세요"));
        assert!(should_translate_lyric_line(&NoopRomanizer, "世界"));
        assert!(!should_translate_lyric_line(&NoopRomanizer, "hello"));
        assert!(!should_translate_lyric_line(&NoopRomanizer, "♪ music"));
    }

    #[test]
    fn strong_latin_signal() {
        assert!(has_strong_non_english_latin_signal("cariño"));
        assert!(!has_strong_non_english_latin_signal("hello world"));
    }

    #[test]
    fn analysis_counts_eligible_lines() {
        let data = json!({"syncedLyrics": "[00:01.00] こんにちは\n[00:02.00] 世界\n[00:03.00] ♪"});
        let analysis = analyze_lyrics_language(&NoopRomanizer, &data);
        assert_eq!(analysis.eligible_line_count, 2);
        assert!(analysis.is_likely_non_english);
        assert!(analysis.is_romanizable);
    }

    struct DetectLines;

    impl Romanizer for DetectLines {
        fn detect_language(&self, text: &str) -> Option<String> {
            if text.contains("quiero") || text.contains("hola") {
                Some("es".into())
            } else if text.contains("logic") {
                Some("pl".into())
            } else if text.contains("hello") || text.contains("stop") {
                Some("en".into())
            } else {
                None
            }
        }
        fn romanize_japanese(&self, _text: &str) -> Option<String> {
            None
        }
        fn romanize_korean(&self, _text: &str) -> Option<String> {
            None
        }
        fn romanize_chinese(&self, _text: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn a_lone_odd_detection_on_an_english_song_is_not_translated() {
        let lines: Vec<String> = ["hello there", "stop the tears", "how is my logic", "hello again"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            select_translatable_lines(&DetectLines, &lines),
            vec![false, false, false, false]
        );
    }

    #[test]
    fn foreign_lines_of_a_foreign_song_are_translated() {
        let lines: Vec<String> = ["te quiero", "hola amigo", "hello"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            select_translatable_lines(&DetectLines, &lines),
            vec![true, true, false]
        );
    }

    #[test]
    fn meta_marks_excluded_language() {
        struct Ja;
        impl Romanizer for Ja {
            fn detect_language(&self, _text: &str) -> Option<String> {
                Some("ja".into())
            }
            fn romanize_japanese(&self, _text: &str) -> Option<String> {
                None
            }
            fn romanize_korean(&self, _text: &str) -> Option<String> {
                None
            }
            fn romanize_chinese(&self, _text: &str) -> Option<String> {
                None
            }
        }
        let data = json!({"syncedLyrics": "[00:01.00] こんにちは"});
        let meta = get_translation_language_meta(&Ja, &data, &["ja".into()]);
        assert!(meta.is_excluded);
        assert!(meta.force_translate);
    }
}
