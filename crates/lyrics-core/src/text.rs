//! Port of `lib/text-utils.js`.

use serde_json::Value;

pub fn has_japanese(text: &str) -> bool {
    text.chars().any(|c| ('\u{3040}'..='\u{30FF}').contains(&c))
}

pub fn has_korean(text: &str) -> bool {
    text.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
}

pub fn has_chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

/// `normalizeExcludedLanguageCodes(input)`: accepts an array or a CSV/space
/// separated string, trims, lower-cases and de-duplicates in first-seen order.
pub fn normalize_excluded_language_codes(input: Option<&Value>) -> Vec<String> {
    let values: Vec<String> = match input {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| js_string_or_empty(Some(item)))
            .collect(),
        Some(other) => {
            let text = js_string_or_empty(Some(other));
            text.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|part| !part.is_empty())
                .map(|part| part.to_string())
                .collect()
        }
        None => Vec::new(),
    };

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let normalized = value.trim().to_lowercase();
        if normalized.is_empty() {
            continue;
        }
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// `String(value || '')` for the values used by the ported code.
pub fn js_string_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(v) if !crate::js::js_truthy(v) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// Jaro-Winkler similarity over UTF-16 code units, matching the JS
/// implementation (including the negative match window for 1-char strings).
pub fn jaro_winkler(str1: &str, str2: &str) -> f64 {
    if str1 == str2 {
        return 1.0;
    }
    if str1.is_empty() || str2.is_empty() {
        return 0.0;
    }
    let s1: Vec<u16> = str1.to_lowercase().encode_utf16().collect();
    let s2: Vec<u16> = str2.to_lowercase().encode_utf16().collect();
    let match_window = (s1.len().max(s2.len()) / 2) as i64 - 1;
    let mut matches = 0usize;
    let mut s1_matches = vec![false; s1.len()];
    let mut s2_matches = vec![false; s2.len()];
    for i in 0..s1.len() {
        let start = (i as i64 - match_window).max(0) as usize;
        let end = ((i as i64 + match_window + 1).min(s2.len() as i64)).max(0) as usize;
        for j in start..end {
            if s2_matches[j] || s1[i] != s2[j] {
                continue;
            }
            s1_matches[i] = true;
            s2_matches[j] = true;
            matches += 1;
            break;
        }
    }
    if matches == 0 {
        return 0.0;
    }
    let mut transpositions = 0usize;
    let mut k = 0usize;
    for i in 0..s1.len() {
        if !s1_matches[i] {
            continue;
        }
        while k < s2.len() && !s2_matches[k] {
            k += 1;
        }
        if k < s2.len() && s1[i] != s2[k] {
            transpositions += 1;
        }
        k += 1;
    }
    let m = matches as f64;
    let jaro = (m / s1.len() as f64 + m / s2.len() as f64 + (m - transpositions as f64 / 2.0) / m) / 3.0;
    let max_prefix = 4.min(s1.len()).min(s2.len());
    let mut prefix = 0usize;
    for i in 0..max_prefix {
        if s1[i] == s2[i] {
            prefix += 1;
        } else {
            break;
        }
    }
    jaro + (prefix as f64 * 0.1 * (1.0 - jaro))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jaro_winkler_matches_node_oracle() {
        // Expected values produced by Node's lib/text-utils.js jaroWinkler.
        let cases: &[(&str, &str, f64)] = &[
            ("martha", "marhta", 0.9611111111111111),
            ("dwayne", "duane", 0.8400000000000001),
            ("dixon", "dicksonx", 0.8133333333333332),
            ("a", "b", 0.0),
            ("a", "a ", 0.8500000000000001),
            ("abc", "", 0.0),
            ("café", "cafe", 0.8833333333333334),
            ("İstanbul", "istanbul", 0.9666666666666666),
            ("😀a", "😀b", 0.8222222222222222),
            ("東京", "東京", 1.0),
            ("abc😀", "abc😁", 0.92),
            ("ABC", "abc", 1.0),
            ("x", "x", 1.0),
        ];
        for (a, b, expected) in cases {
            let actual = jaro_winkler(a, b);
            assert!(
                (actual - expected).abs() < 1e-12,
                "jaroWinkler({a:?}, {b:?}) = {actual}, expected {expected}"
            );
        }
    }

    #[test]
    fn jaro_winkler_known_values() {
        assert_eq!(jaro_winkler("abc", "abc"), 1.0);
        assert_eq!(jaro_winkler("", "abc"), 0.0);
        let score = jaro_winkler("martha", "marhta");
        assert!(score > 0.96 && score < 0.97, "score = {score}");
    }

    #[test]
    fn jaro_winkler_single_char_has_no_match() {
        // matchWindow is -1 when both strings are one character, so nothing matches.
        assert_eq!(jaro_winkler("a", "b"), 0.0);
        // Unlike the above, "a" vs "a " has a match window of 0.
        assert!((jaro_winkler("a", "a ") - 0.85).abs() < 1e-12);
    }

    #[test]
    fn script_detection() {
        assert!(has_japanese("こんにちは"));
        assert!(has_korean("안녕"));
        assert!(has_chinese("世界"));
    }

    #[test]
    fn exclusion_normalization_dedupes_in_order() {
        let input = serde_json::json!("EN, es en ,, Fr");
        assert_eq!(
            normalize_excluded_language_codes(Some(&input)),
            vec!["en", "es", "fr"]
        );
        let input = serde_json::json!(["EN", "en", " Fr "]);
        assert_eq!(
            normalize_excluded_language_codes(Some(&input)),
            vec!["en", "fr"]
        );
    }
}
