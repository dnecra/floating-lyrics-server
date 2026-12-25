//! Script detection and small JSON-field helpers.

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

/// Normalizes excluded language codes (accepts JSON array or comma/whitespace string),
/// trimming, lower-casing and de-duplicating in first-seen order.
pub fn normalize_excluded_language_codes(input: Option<&Value>) -> Vec<String> {
    let values: Vec<String> = match input {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(text)) => text
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let normalized = value.trim().to_lowercase();
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Extracts a string value from a JSON field, returning an empty string for null/missing.
pub fn value_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Extracts a finite `f64` from a JSON number or numeric string.
pub fn value_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

/// True if a JSON field is a non-empty string, `true`, non-zero finite number, or non-empty array/object.
pub fn value_present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v.is_finite() && v != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// True when a lyric line is empty or consists only of musical note symbols / whitespace.
pub fn is_note_or_blank(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\u{266A}' | '\u{266B}' | '\u{266C}' | '\u{2669}' | '\u{1F3B5}' | '\u{1F3B6}' | '\u{FE0F}'
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn note_detection() {
        assert!(is_note_or_blank(""));
        assert!(is_note_or_blank("  ♪ ♫ "));
        assert!(!is_note_or_blank("hello ♪"));
    }
}
