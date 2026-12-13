//! Japanese romanization: lindera tokenization + a Hepburn renderer.
//!
//! Enabled with the `ja` cargo feature (dictionary downloaded at build time).

/// Romanizes Japanese text (Hepburn, spaced, macrons) or returns `None`
/// when the feature or dictionary is unavailable.
pub fn romanize(text: &str) -> Option<String> {
    #[cfg(feature = "ja")]
    {
        ja_impl(text)
    }
    #[cfg(not(feature = "ja"))]
    {
        let _ = text;
        None
    }
}

#[cfg(feature = "ja")]
fn ja_impl(text: &str) -> Option<String> {
    use lindera::analysis::tokenizer::Tokenizer;
    use lindera::mode::Mode;
    use lindera::segmenter::Segmenter;
    use lindera::dictionary::load_dictionary;

    if text.trim().is_empty() {
        return None;
    }
    let dictionary = load_dictionary("embedded://ipadic").ok()?;
    let segmenter = Segmenter::new(Mode::Normal, dictionary, None);
    let tokenizer = Tokenizer::new(segmenter);
    let mut tokens = tokenizer.tokenize(text).ok()?;

    let mut parts: Vec<String> = Vec::new();
    for token in tokens.iter_mut() {
        let surface = token.surface.to_string();
        let details: Vec<String> = token.details().iter().map(|d| d.to_string()).collect();
        let pos = details.first().map(|d| d.as_str()).unwrap_or("");
        let reading = details.get(7).map(|d| d.as_str()).unwrap_or("*");
        let reading = if reading == "*" { surface.as_str() } else { reading };

        // Particle rule: は/へ/を pronounced wa/e/o.
        if pos == "助詞" && matches!(surface.as_str(), "は" | "へ" | "を") {
            parts.push(match surface.as_str() {
                "は" => "wa".to_string(),
                "へ" => "e".to_string(),
                _ => "o".to_string(),
            });
            continue;
        }
        if surface.chars().all(|c| c.is_ascii_punctuation() || c.is_whitespace()) {
            parts.push(surface);
            continue;
        }
        parts.push(katakana_to_hepburn(reading));
    }
    let joined = parts.join(" ");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(feature = "ja")]
fn katakana_to_hepburn(reading: &str) -> String {
    let hiragana: String = reading
        .chars()
        .map(|c| {
            if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect();
    let mut out = String::new();
    let chars: Vec<char> = hiragana.chars().collect();
    let mut i = 0;
    let mut geminate = false;
    while i < chars.len() {
        let c = chars[i];
        if c == 'っ' {
            geminate = true;
            i += 1;
            continue;
        }
        if c == 'ん' {
            let next = chars.get(i + 1).copied();
            match next {
                Some(n) if "bmp".contains(n) => out.push('m'),
                Some(n) if n == 'や' || n == 'ゆ' || n == 'よ' || "あいうえお".contains(n) => {
                    out.push_str("n'")
                }
                _ => out.push('n'),
            }
            i += 1;
            continue;
        }
        // Try two-character digraph first.
        let digraph: Option<&str> = chars.get(i + 1).and_then(|next| {
            let pair = format!("{c}{next}");
            match pair.as_str() {
                "きゃ" => Some("kya"), "きゅ" => Some("kyu"), "きょ" => Some("kyo"),
                "しゃ" => Some("sha"), "しゅ" => Some("shu"), "しょ" => Some("sho"),
                "ちゃ" => Some("cha"), "ちゅ" => Some("chu"), "ちょ" => Some("cho"),
                "にゃ" => Some("nya"), "にゅ" => Some("nyu"), "にょ" => Some("nyo"),
                "ひゃ" => Some("hya"), "ひゅ" => Some("hyu"), "ひょ" => Some("hyo"),
                "みゃ" => Some("mya"), "みゅ" => Some("myu"), "みょ" => Some("myo"),
                "りゃ" => Some("rya"), "りゅ" => Some("ryu"), "りょ" => Some("ryo"),
                "ぎゃ" => Some("gya"), "ぎゅ" => Some("gyu"), "ぎょ" => Some("gyo"),
                "じゃ" => Some("ja"), "じゅ" => Some("ju"), "じょ" => Some("jo"),
                "びゃ" => Some("bya"), "びゅ" => Some("byu"), "びょ" => Some("byo"),
                "ぴゃ" => Some("pya"), "ぴゅ" => Some("pyu"), "ぴょ" => Some("pyo"),
                "ふぁ" => Some("fa"), "ふぃ" => Some("fi"), "ふぇ" => Some("fe"), "ふぉ" => Some("fo"),
                "てぃ" => Some("ti"), "でぃ" => Some("di"), "うぃ" => Some("wi"),
                "うぇ" => Some("we"), "うぉ" => Some("wo"), "ゔぁ" => Some("va"),
                "ゔぃ" => Some("vi"), "ゔぇ" => Some("ve"), "ゔぉ" => Some("vo"),
                _ => None,
            }
        });
        let (roman, consumed) = match digraph {
            Some(roman) => (roman.to_string(), 2),
            None => (single_kana(c).to_string(), 1),
        };
        i += consumed;
        if geminate {
            let doubled = if roman.starts_with("ch") {
                format!("t{roman}")
            } else {
                roman.chars().next().map(|first| format!("{first}{roman}")).unwrap_or(roman)
            };
            out.push_str(&doubled);
            geminate = false;
        } else {
            out.push_str(&roman);
        }
    }
    apply_long_vowels(&out)
}

#[cfg(feature = "ja")]
fn single_kana(c: char) -> &'static str {
    match c {
        'あ' => "a", 'い' => "i", 'う' => "u", 'え' => "e", 'お' => "o",
        'か' => "ka", 'き' => "ki", 'く' => "ku", 'け' => "ke", 'こ' => "ko",
        'さ' => "sa", 'し' => "shi", 'す' => "su", 'せ' => "se", 'そ' => "so",
        'た' => "ta", 'ち' => "chi", 'つ' => "tsu", 'て' => "te", 'と' => "to",
        'な' => "na", 'に' => "ni", 'ぬ' => "nu", 'ね' => "ne", 'の' => "no",
        'は' => "ha", 'ひ' => "hi", 'ふ' => "fu", 'へ' => "he", 'ほ' => "ho",
        'ま' => "ma", 'み' => "mi", 'む' => "mu", 'め' => "me", 'も' => "mo",
        'や' => "ya", 'ゆ' => "yu", 'よ' => "yo",
        'ら' => "ra", 'り' => "ri", 'る' => "ru", 'れ' => "re", 'ろ' => "ro",
        'わ' => "wa", 'ゐ' => "i", 'ゑ' => "e", 'を' => "o",
        'が' => "ga", 'ぎ' => "gi", 'ぐ' => "gu", 'げ' => "ge", 'ご' => "go",
        'ざ' => "za", 'じ' => "ji", 'ず' => "zu", 'ぜ' => "ze", 'ぞ' => "zo",
        'だ' => "da", 'ぢ' => "ji", 'づ' => "zu", 'で' => "de", 'ど' => "do",
        'ば' => "ba", 'び' => "bi", 'ぶ' => "bu", 'べ' => "be", 'ぼ' => "bo",
        'ぱ' => "pa", 'ぴ' => "pi", 'ぷ' => "pu", 'ぺ' => "pe", 'ぽ' => "po",
        'ゔ' => "vu", 'ー' => "-",
        other => return Box::leak(other.to_string().into_boxed_str()),
    }
}

#[cfg(feature = "ja")]
fn apply_long_vowels(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '-' {
            // ー repeats the previous vowel as a macron.
            let previous = out.chars().last();
            if let Some(vowel) = previous.filter(|p| "aeiou".contains(*p)) {
                out.pop();
                out.push(macron(vowel));
            }
            i += 1;
            continue;
        }
        if matches!(c, 'a' | 'i' | 'u' | 'e' | 'o') {
            if let Some(&next) = chars.get(i + 1) {
                let long = matches!((c, next), ('o', 'u') | ('o', 'o') | ('u', 'u') | ('a', 'a') | ('i', 'i') | ('e', 'e'));
                if long {
                    out.push(macron(c));
                    i += 2;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(feature = "ja")]
fn macron(vowel: char) -> char {
    match vowel {
        'a' => 'ā',
        'i' => 'ī',
        'u' => 'ū',
        'e' => 'ē',
        'o' => 'ō',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn without_feature_returns_none() {
        #[cfg(not(feature = "ja"))]
        assert_eq!(super::romanize("こんにちは"), None);
    }

    #[test]
    fn with_feature_romanizes() {
        #[cfg(feature = "ja")]
        {
            let out = super::romanize("こんにちは世界").unwrap_or_default();
            assert_eq!(out, "konnichiha sekai");
        }
    }
}
