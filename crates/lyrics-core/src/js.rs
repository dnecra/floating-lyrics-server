//! JavaScript-compatible primitives used by the ported code.
//!
//! The Node implementation relies on a handful of V8-specific behaviours
//! (prefix number parsing, TimSort, UTF-16 string indexing). These helpers
//! reproduce them so the Rust port is behaviourally identical.

/// `parseFloat(value)` from JavaScript: parses the longest numeric prefix.
pub fn js_parse_float(input: &str) -> f64 {
    let s = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if s.is_empty() {
        return f64::NAN;
    }
    let (sign, rest) = match s.as_bytes()[0] {
        b'-' => (-1.0, &s[1..]),
        b'+' => (1.0, &s[1..]),
        _ => (1.0, s),
    };
    let lower = rest.to_ascii_lowercase();
    if lower.starts_with("infinity") {
        return sign * f64::INFINITY;
    }
    if lower.starts_with("nan") {
        return f64::NAN;
    }

    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut seen_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        seen_digit = true;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            seen_digit = true;
        }
    }
    if !seen_digit {
        return f64::NAN;
    }
    let mantissa_end = i;
    // Exponent is only consumed when at least one digit follows it.
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let digits_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > digits_start {
            i = j;
        } else {
            i = mantissa_end;
        }
    }
    let text = &rest[..i];
    sign * text.parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseInt(value, 10)` from JavaScript.
pub fn js_parse_int(input: &str, radix: u32) -> Option<i64> {
    let radix = if radix == 0 { 10 } else { radix };
    if !(2..=36).contains(&radix) {
        return None;
    }
    let s = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if s.is_empty() {
        return None;
    }
    let (sign, rest) = match s.as_bytes()[0] {
        b'-' => (-1i64, &s[1..]),
        b'+' => (1i64, &s[1..]),
        _ => (1i64, s),
    };
    if radix == 16 {
        if rest.len() >= 2 && rest.as_bytes()[0] == b'0' && (rest.as_bytes()[1] == b'x' || rest.as_bytes()[1] == b'X') {
            return parse_radix(&rest[2..], radix).map(|v| sign.wrapping_mul(v));
        }
    }
    if radix == 10 && rest.len() >= 2 && rest.as_bytes()[0] == b'0' && (rest.as_bytes()[1] == b'x' || rest.as_bytes()[1] == b'X') {
        // parseInt("0x10", 10) == 0
        return Some(0);
    }
    parse_radix(rest, radix).map(|v| sign.wrapping_mul(v))
}

fn parse_radix(text: &str, radix: u32) -> Option<i64> {
    let mut value: i64 = 0;
    let mut any = false;
    for c in text.chars() {
        let Some(digit) = c.to_digit(radix) else {
            break;
        };
        value = value.wrapping_mul(radix as i64).wrapping_add(digit as i64);
        any = true;
    }
    if any { Some(value) } else { None }
}

/// `Number(value)` for the subset used by the ported code.
pub fn js_number(value: &serde_json::Value) -> f64 {
    match value {
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        serde_json::Value::Bool(b) => {
            if *b { 1.0 } else { 0.0 }
        }
        serde_json::Value::Null => 0.0,
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => f64::NAN,
    }
}

/// `Number(value) || fallback` where NaN and 0 are falsy.
pub fn js_number_or(value: &serde_json::Value, fallback: f64) -> f64 {
    let n = js_number(value);
    if n.is_finite() && n != 0.0 { n } else { fallback }
}

/// JavaScript truthiness for JSON values.
pub fn js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().map(|v| v != 0.0 && !v.is_nan()).unwrap_or(false),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

/// `Number.isFinite(n)`.
pub fn is_finite_number(n: f64) -> bool {
    n.is_finite()
}

/// `Math.floor` for f64 (returns f64 like JS).
pub fn floor(n: f64) -> f64 {
    n.floor()
}

/// Mirrors V8's TimSort for the short arrays (< 64) used by the lyrics
/// ranking comparators. The comparators are not strict weak orders, so the
/// exact comparison sequence matters.
pub fn js_sort_by<T, F>(items: &mut [T], compare: F)
where
    F: Fn(&T, &T) -> f64,
{
    let n = items.len();
    if n < 2 {
        return;
    }
    if n < 64 {
        // findRun: detect the initial run, reversing a strictly descending prefix.
        // NaN comparator results make both `< 0` and `>= 0` false, exactly as in JS.
        let mut run_len = 1;
        if n > 1 {
            if compare(&items[1], &items[0]) < 0.0 {
                while run_len < n && compare(&items[run_len], &items[run_len - 1]) < 0.0 {
                    run_len += 1;
                }
                items[..run_len].reverse();
            } else {
                while run_len < n && compare(&items[run_len], &items[run_len - 1]) >= 0.0 {
                    run_len += 1;
                }
            }
        }
        // Binary insertion sort of the remaining elements into the sorted prefix.
        for start in run_len..n {
            let mut left = 0usize;
            let mut right = start;
            while left < right {
                let mid = (left + right) / 2;
                if compare(&items[start], &items[mid]) < 0.0 {
                    right = mid;
                } else {
                    left = mid + 1;
                }
            }
            if left < start {
                items[left..=start].rotate_right(1);
            }
        }
    } else {
        // Stable merge sort. Large arrays never occur in the lyrics pipeline,
        // but remain stable and deterministic if they do.
        merge_sort_by(items, &compare);
    }
}

fn merge_sort_by<T, F>(items: &mut [T], compare: &F)
where
    F: Fn(&T, &T) -> f64,
{
    let n = items.len();
    if n < 2 {
        return;
    }
    let mid = n / 2;
    merge_sort_by(&mut items[..mid], compare);
    merge_sort_by(&mut items[mid..], compare);
    // Rotate-based merge keeps this simple without requiring T: Clone.
    let mut i = 0;
    let mut j = mid;
    while i < j && j < n {
        if compare(&items[j], &items[i]) < 0.0 {
            items[i..=j].rotate_right(1);
            j += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
}

/// `JSON.stringify` number formatting: integral values in the safe range are
/// printed without a trailing `.0`.
pub fn js_number_to_json(n: f64) -> serde_json::Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e21 {
        serde_json::Value::Number(serde_json::Number::from(n as i64))
    } else if n.is_finite() {
        serde_json::Number::from_f64(n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)
    } else {
        // JSON.stringify(NaN) and JSON.stringify(Infinity) are "null".
        serde_json::Value::Null
    }
}

/// Assigns `key` on a JSON object, mirroring `obj.key = value`.
pub fn set_key(object: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: serde_json::Value) {
    object.insert(key.to_string(), value);
}

/// Reads `object.key` or `undefined` (represented as `None`).
pub fn get_key<'a>(object: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    object.as_object().and_then(|o| o.get(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_float_matches_js() {
        assert_eq!(js_parse_float("12abc"), 12.0);
        assert_eq!(js_parse_float("  -3.5e2xyz"), -350.0);
        assert_eq!(js_parse_float(".5"), 0.5);
        assert!(js_parse_float("abc").is_nan());
        assert!(js_parse_float("").is_nan());
        assert_eq!(js_parse_float("1e"), 1.0);
        assert_eq!(js_parse_float("Infinity"), f64::INFINITY);
        assert!(js_parse_float("NaN").is_nan());
    }

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(js_parse_int("12abc", 10), Some(12));
        assert_eq!(js_parse_int("  -7", 10), Some(-7));
        assert_eq!(js_parse_int("0x10", 10), Some(0));
        assert_eq!(js_parse_int("0x10", 16), Some(16));
        assert_eq!(js_parse_int("", 10), None);
        assert_eq!(js_parse_int("abc", 10), None);
    }

    #[test]
    fn sort_matches_insertion_semantics() {
        let mut values = vec![3, 1, 2, 1];
        js_sort_by(&mut values, |a, b| (*a as f64) - (*b as f64));
        assert_eq!(values, vec![1, 1, 2, 3]);
    }
}
