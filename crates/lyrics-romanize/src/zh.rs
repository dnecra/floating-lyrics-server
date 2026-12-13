//! Chinese romanization: lindera CC-CEDICT segmentation with a char-level
//! pinyin fallback. Enabled with the `zh` cargo feature.

/// Romanizes the Han segments of `text`, leaving everything else untouched.
pub fn romanize(text: &str) -> Option<String> {
    #[cfg(feature = "zh")]
    {
        zh_impl(text)
    }
    #[cfg(not(feature = "zh"))]
    {
        let _ = text;
        None
    }
}

#[cfg(feature = "zh")]
fn zh_impl(text: &str) -> Option<String> {
    use lindera::analysis::tokenizer::Tokenizer;
    use lindera::dictionary::load_dictionary;
    use lindera::mode::Mode;
    use lindera::segmenter::Segmenter;

    if text.trim().is_empty() {
        return None;
    }
    let dictionary = load_dictionary("embedded://cc-cedict").ok()?;
    let segmenter = Segmenter::new(Mode::Normal, dictionary, None);
    let tokenizer = Tokenizer::new(segmenter);

    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
        out.push_str(&rest[..start]);
        let han_len: usize = rest[start..]
            .char_indices()
            .take_while(|(_, c)| ('\u{4E00}'..='\u{9FFF}').contains(c))
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        let segment = &rest[start..start + han_len];
        out.push_str(&romanize_segment(&tokenizer, segment));
        rest = &rest[start + han_len..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(feature = "zh")]
fn romanize_segment(tokenizer: &lindera::analysis::tokenizer::Tokenizer, segment: &str) -> String {
    let Ok(mut tokens) = tokenizer.tokenize(segment) else {
        return segment.to_string();
    };
    let mut parts: Vec<String> = Vec::new();
    for token in tokens.iter_mut() {
        let surface = token.surface.to_string();
        let details: Vec<String> = token.details().iter().map(|d| d.to_string()).collect();
        let char_count = surface.chars().count();
        // CC-CEDICT details: [4] is the pinyin reading, [7] is the English gloss.
        let reading = details.get(4).map(|d| d.as_str()).unwrap_or("*");
        let romanized = if char_count > 1 && reading != "*" {
            clean_cedict_reading(reading)
        } else {
            use pinyin::ToPinyin;
            surface
                .as_str()
                .to_pinyin()
                .flatten()
                .map(|p| p.plain())
                .collect::<Vec<_>>()
                .join("")
        };
        if romanized.trim().is_empty() {
            parts.push(surface);
        } else {
            parts.push(romanized);
        }
    }
    parts.join(" ")
}

#[cfg(feature = "zh")]
fn clean_cedict_reading(reading: &str) -> String {
    reading
        .split_whitespace()
        .map(|syllable| {
            let without_tone = syllable.trim_end_matches(|c: char| c.is_ascii_digit());
            without_tone.replace("u:", "ü").to_lowercase()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn without_feature_returns_none() {
        #[cfg(not(feature = "zh"))]
        assert_eq!(super::romanize("世界"), None);
    }

    #[test]
    fn with_feature_romanizes() {
        #[cfg(feature = "zh")]
        {
            let out = super::romanize("世界").unwrap_or_default();
            assert_eq!(out, "shi jie");
        }
    }
}
