//! Korean romanization.
//!
//! This is a Rust port of `romanize()` from [`es-hangul`](https://github.com/toss/es-hangul)
//! v2.3.8 (MIT licensed), including the sound-change standardization
//! (`standardizePronunciation`) that runs before the jamo-to-latin mapping.
//! The port keeps the original rule order and tables so that its output matches
//! the JavaScript implementation.

/// Romanizes Hangul text. Returns `None` for empty/whitespace-only input.
pub fn romanize(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    let changed = standardize_pronunciation(text, false);
    let chars: Vec<char> = changed.chars().collect();
    let mut out = String::with_capacity(changed.len());
    for index in 0..chars.len() {
        out.push_str(&romanize_syllable(&chars, index));
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Jamo tables
// ---------------------------------------------------------------------------

const CHOSEONGS: [&str; 19] = [
    "ㄱ", "ㄲ", "ㄴ", "ㄷ", "ㄸ", "ㄹ", "ㅁ", "ㅂ", "ㅃ", "ㅅ", "ㅆ", "ㅇ", "ㅈ", "ㅉ", "ㅊ", "ㅋ",
    "ㅌ", "ㅍ", "ㅎ",
];

const CHOSEONG_ROMAN: [&str; 19] = [
    "g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p",
    "h",
];

/// Jungseong as produced by `disassembleCompleteCharacter` (i.e. compound
/// vowels are split into their component jamo). The index is the syllable's
/// vowel index.
const JUNGSEONGS: [&str; 21] = [
    "ㅏ", "ㅐ", "ㅑ", "ㅒ", "ㅓ", "ㅔ", "ㅕ", "ㅖ", "ㅗ", "ㅗㅏ", "ㅗㅐ", "ㅗㅣ", "ㅛ", "ㅜ", "ㅜㅓ",
    "ㅜㅔ", "ㅜㅣ", "ㅠ", "ㅡ", "ㅡㅣ", "ㅣ",
];

/// Jongseong as produced by `disassembleCompleteCharacter` (compound final
/// consonants are split). The index is the syllable's jongseong index.
const JONGSEONGS: [&str; 28] = [
    "", "ㄱ", "ㄲ", "ㄱㅅ", "ㄴ", "ㄴㅈ", "ㄴㅎ", "ㄷ", "ㄹ", "ㄹㄱ", "ㄹㅁ", "ㄹㅂ", "ㄹㅅ", "ㄹㅌ",
    "ㄹㅍ", "ㄹㅎ", "ㅁ", "ㅂ", "ㅂㅅ", "ㅅ", "ㅆ", "ㅇ", "ㅈ", "ㅊ", "ㅋ", "ㅌ", "ㅍ", "ㅎ",
];

/// (disassembled vowel, composed vowel, latin romanization).
const VOWELS: [(&str, char, &str); 21] = [
    ("ㅏ", 'ㅏ', "a"),
    ("ㅐ", 'ㅐ', "ae"),
    ("ㅑ", 'ㅑ', "ya"),
    ("ㅒ", 'ㅒ', "yae"),
    ("ㅓ", 'ㅓ', "eo"),
    ("ㅔ", 'ㅔ', "e"),
    ("ㅕ", 'ㅕ', "yeo"),
    ("ㅖ", 'ㅖ', "ye"),
    ("ㅗ", 'ㅗ', "o"),
    ("ㅗㅏ", 'ㅘ', "wa"),
    ("ㅗㅐ", 'ㅙ', "wae"),
    ("ㅗㅣ", 'ㅚ', "oe"),
    ("ㅛ", 'ㅛ', "yo"),
    ("ㅜ", 'ㅜ', "u"),
    ("ㅜㅓ", 'ㅝ', "wo"),
    ("ㅜㅔ", 'ㅞ', "we"),
    ("ㅜㅣ", 'ㅟ', "wi"),
    ("ㅠ", 'ㅠ', "yu"),
    ("ㅡ", 'ㅡ', "eu"),
    ("ㅡㅣ", 'ㅢ', "ui"),
    ("ㅣ", 'ㅣ', "i"),
];

// ---------------------------------------------------------------------------
// Syllable model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct Syllable {
    choseong: String,
    jungseong: String,
    jongseong: String,
}

impl Syllable {
    fn new(choseong: &str, jungseong: &str, jongseong: &str) -> Self {
        Self {
            choseong: choseong.to_string(),
            jungseong: jungseong.to_string(),
            jongseong: jongseong.to_string(),
        }
    }
}

fn is_hangul_character(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

fn is_hangul_alphabet(c: char) -> bool {
    ('ㄱ'..='ㅣ').contains(&c)
}

fn disassemble_complete(c: char) -> Option<Syllable> {
    let code = c as u32;
    if !(0xAC00..=0xD7A3).contains(&code) {
        return None;
    }
    let index = code - 0xAC00;
    let jongseong = (index % 28) as usize;
    let jungseong = ((index / 28) % 21) as usize;
    let choseong = (index / (28 * 21)) as usize;
    Some(Syllable::new(
        CHOSEONGS[choseong],
        JUNGSEONGS[jungseong],
        JONGSEONGS[jongseong],
    ))
}

/// Equivalent of `combineCharacter`. On invalid components (where es-hangul
/// throws) the jamo are returned verbatim instead of panicking.
fn combine_character(choseong: &str, jungseong: &str, jongseong: &str) -> String {
    let choseong_index = CHOSEONGS.iter().position(|item| *item == choseong);
    let jungseong_index = JUNGSEONGS.iter().position(|item| *item == jungseong);
    let jongseong_index = JONGSEONGS.iter().position(|item| *item == jongseong);
    match (choseong_index, jungseong_index, jongseong_index) {
        (Some(cho), Some(jung), Some(jong)) => {
            let code = 0xAC00 + (cho * 21 * 28 + jung * 28 + jong) as u32;
            char::from_u32(code).unwrap().to_string()
        }
        _ => format!("{choseong}{jungseong}{jongseong}"),
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn contains(list: &[&str], item: &str) -> bool {
    list.contains(&item)
}

fn lookup<'a>(map: &'a [(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    map.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn compose_vowel(disassembled: &str) -> Option<char> {
    VOWELS
        .iter()
        .find(|(dis, _, _)| *dis == disassembled)
        .map(|(_, composed, _)| *composed)
}

fn vowel_roman(composed: char) -> Option<&'static str> {
    VOWELS
        .iter()
        .find(|(_, vowel, _)| *vowel == composed)
        .map(|(_, _, roman)| *roman)
}

fn choseong_roman(jamo: char) -> Option<&'static str> {
    CHOSEONGS
        .iter()
        .position(|item| item.chars().next() == Some(jamo))
        .map(|index| CHOSEONG_ROMAN[index])
}

fn jongseong_roman(jongseong: &str) -> &'static str {
    match jongseong {
        "ㄱ" => "k",
        "ㄴ" => "n",
        "ㄷ" => "t",
        "ㄹ" => "l",
        "ㅁ" => "m",
        "ㅂ" => "p",
        "ㅇ" => "ng",
        "" => "",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Romanization of a single character of the standardized string
// ---------------------------------------------------------------------------

fn romanize_syllable(chars: &[char], index: usize) -> String {
    let syllable = chars[index];
    if is_hangul_character(syllable) {
        let disassembled = disassemble_complete(syllable).unwrap();
        let mut choseong = choseong_roman(disassembled.choseong.chars().next().unwrap())
            .unwrap_or("")
            .to_string();
        let jungseong = compose_vowel(&disassembled.jungseong)
            .and_then(vowel_roman)
            .unwrap_or("");
        let jongseong = jongseong_roman(&disassembled.jongseong);

        if disassembled.choseong == "ㄹ"
            && index > 0
            && is_hangul_character(chars[index - 1])
        {
            let previous = disassemble_complete(chars[index - 1]).unwrap();
            if previous.jongseong == "ㄹ" {
                choseong = "l".to_string();
            }
        }
        return format!("{choseong}{jungseong}{jongseong}");
    }
    if let Some(roman) = vowel_roman(syllable) {
        return roman.to_string();
    }
    if let Some(roman) = choseong_roman(syllable) {
        return roman.to_string();
    }
    syllable.to_string()
}

// ---------------------------------------------------------------------------
// Pronunciation standardization (port of standardizePronunciation)
// ---------------------------------------------------------------------------

const SAI_SIOT_EXCEPTIONS: [(&str, &str); 5] = [
    ("베갯잇", "베갠닏"),
    ("깻잎", "깬닙"),
    ("나뭇잎", "나문닙"),
    ("도리깻열", "도리깬녈"),
    ("뒷윷", "뒨뉻"),
];

const SINGLE_WORD_EXCEPTIONS: [(&str, &str); 1] = [("전역", "저녁")];

const EUNGGA_EOMNEUN_JAEUM: &str = "ㅇ";

const NAMED_JAMO: [&str; 7] = ["기역", "니은", "리을", "미음", "비읍", "시옷", "이응"];
const SPECIAL_JAMO: [&str; 7] = ["디귿", "지읒", "치읓", "키읔", "티읕", "피읖", "히읗"];
const SPECIAL_JAMO_PRON: [(&str, &str); 7] = [
    ("ㄷ", "ㅅ"),
    ("ㅈ", "ㅅ"),
    ("ㅊ", "ㅅ"),
    ("ㅌ", "ㅅ"),
    ("ㅎ", "ㅅ"),
    ("ㅋ", "ㄱ"),
    ("ㅍ", "ㅂ"),
];
const EUM_UI_DONGHWA: [(&str, &str); 3] = [("ㄷ", "ㅈ"), ("ㅌ", "ㅊ"), ("ㄹㅌ", "ㅊ")];

const LEAD_VOWELS: [&str; 7] = ["ㅏ", "ㅐ", "ㅓ", "ㅔ", "ㅗ", "ㅜ", "ㅟ"];
const FOLLOW_VOWELS: [&str; 7] = ["ㅑ", "ㅕ", "ㅛ", "ㅠ", "ㅣ", "ㅒ", "ㅖ"];
const NL_N_CHANGE: [&str; 6] = ["ㄱ", "ㄴ", "ㄷ", "ㅁ", "ㅂ", "ㅇ"];
const NL_R_CHANGE: [&str; 1] = ["ㄹ"];
const JAEUM_DONGHWA_N: [&str; 4] = ["ㅁ", "ㅇ", "ㄱ", "ㅂ"];
const BINUM_IEUNG: [&str; 5] = ["ㄱ", "ㄲ", "ㅋ", "ㄱㅅ", "ㄹㄱ"];
const BINUM_N: [&str; 7] = ["ㄷ", "ㅅ", "ㅆ", "ㅈ", "ㅊ", "ㅌ", "ㅎ"];
const BINUM_M: [&str; 5] = ["ㅂ", "ㅍ", "ㄹㅂ", "ㄹㅍ", "ㅂㅅ"];

const BATCHIM_H: [&str; 3] = ["ㅎ", "ㄴㅎ", "ㄹㅎ"];
const BATCHIM_H_PRON: [(&str, &str); 4] = [("ㄱ", "ㅋ"), ("ㄷ", "ㅌ"), ("ㅈ", "ㅊ"), ("ㅅ", "ㅆ")];
const FIRST_SOUND_H: [&str; 7] = ["ㄱ", "ㄹㄱ", "ㄷ", "ㅂ", "ㄹㅂ", "ㅈ", "ㄴㅈ"];
const FIRST_SOUND_H_PRON: [(&str, &str); 7] = [
    ("ㄱ", "ㅋ"),
    ("ㄹㄱ", "ㅋ"),
    ("ㄷ", "ㅌ"),
    ("ㅂ", "ㅍ"),
    ("ㄹㅂ", "ㅍ"),
    ("ㅈ", "ㅊ"),
    ("ㄴㅈ", "ㅊ"),
];

const BATCHIM_REPRESENTATIVE: [(&str, &str); 17] = [
    ("ㄲ", "ㄱ"),
    ("ㅋ", "ㄱ"),
    ("ㄱㅅ", "ㄱ"),
    ("ㄹㄱ", "ㄱ"),
    ("ㅅ", "ㄷ"),
    ("ㅆ", "ㄷ"),
    ("ㅈ", "ㄷ"),
    ("ㅊ", "ㄷ"),
    ("ㅌ", "ㄷ"),
    ("ㅍ", "ㅂ"),
    ("ㅂㅅ", "ㅂ"),
    ("ㄹㅍ", "ㅂ"),
    ("ㄴㅈ", "ㄴ"),
    ("ㄹㅂ", "ㄹ"),
    ("ㄹㅅ", "ㄹ"),
    ("ㄹㅌ", "ㄹ"),
    ("ㄹㅁ", "ㅁ"),
];

const DOEN_SORI: [(&str, &str); 5] = [("ㄱ", "ㄲ"), ("ㄷ", "ㄸ"), ("ㅂ", "ㅃ"), ("ㅅ", "ㅆ"), ("ㅈ", "ㅉ")];
const DOEN_SORI_BATCHIM: [&str; 16] = [
    "ㄱ", "ㄲ", "ㅋ", "ㄱㅅ", "ㄹㄱ", "ㄷ", "ㅅ", "ㅆ", "ㅈ", "ㅊ", "ㅌ", "ㅂ", "ㅍ", "ㄹㅂ", "ㄹㅍ",
    "ㅂㅅ",
];
const EOGAN_BATCHIM: [&str; 6] = ["ㄴ", "ㄴㅈ", "ㅁ", "ㄹㅁ", "ㄹㅂ", "ㄹㅌ"];

const JAEUMGUN_SIMPLIFICATION: [&str; 11] = [
    "ㄹㅁ", "ㄱㅅ", "ㄹㄱ", "ㄹㅂ", "ㄹㅅ", "ㅂㅅ", "ㄴㅈ", "ㄴㅎ", "ㄹㅌ", "ㄹㅍ", "ㄹㅎ",
];
const JAEUMGUN_SIMPLIFICATION_RESULT: [(&str, &str); 11] = [
    ("ㄱㅅ", "ㄱ"),
    ("ㄴㅈ", "ㄴ"),
    ("ㄴㅎ", "ㄴ"),
    ("ㄹㄱ", "ㄱ"),
    ("ㄹㅁ", "ㅁ"),
    ("ㄹㅂ", "ㄹ"),
    ("ㄹㅅ", "ㄹ"),
    ("ㄹㅌ", "ㄹ"),
    ("ㄹㅍ", "ㄹ"),
    ("ㄹㅎ", "ㄹ"),
    ("ㅂㅅ", "ㅂ"),
];

fn find_exception(hangul: &str) -> Option<String> {
    lookup(&SAI_SIOT_EXCEPTIONS, hangul)
        .or_else(|| lookup(&SINGLE_WORD_EXCEPTIONS, hangul))
        .map(str::to_string)
}

fn standardize_pronunciation(hangul: &str, hard_conversion: bool) -> String {
    if hangul.is_empty() {
        return String::new();
    }
    if let Some(exception) = find_exception(hangul) {
        return exception;
    }
    hangul
        .split(' ')
        .map(|phrase| transform_hangul_phrase(phrase, hard_conversion))
        .collect::<Vec<_>>()
        .join(" ")
}

fn transform_hangul_phrase(phrase: &str, hard_conversion: bool) -> String {
    let (not_hangul, disassembled) = split_phrase(phrase);
    let phrase_chars: Vec<char> = phrase.chars().collect();
    let processed = process_syllables(disassembled, &phrase_chars, hard_conversion);
    assemble_changed_hangul(processed, not_hangul)
}

/// (characters that are not complete Hangul syllables with their original
/// index, disassembled Hangul syllables)
fn split_phrase(phrase: &str) -> (Vec<(usize, char)>, Vec<Syllable>) {
    let mut not_hangul = Vec::new();
    let mut hangul = Vec::new();
    for (index, character) in phrase.chars().enumerate() {
        if !is_hangul_character(character) || is_hangul_alphabet(character) {
            not_hangul.push((index, character));
        } else if let Some(syllable) = disassemble_complete(character) {
            hangul.push(syllable);
        }
    }
    (not_hangul, hangul)
}

fn process_syllables(
    mut syllables: Vec<Syllable>,
    phrase: &[char],
    hard_conversion: bool,
) -> Vec<Syllable> {
    let length = syllables.len();
    let mut result = Vec::with_capacity(length);
    for index in 0..length {
        let next_syllable = if index + 1 < length {
            Some(syllables[index + 1].clone())
        } else {
            None
        };
        let (current, next) =
            apply_rules(&syllables[index], next_syllable, index, phrase, hard_conversion);
        if let Some(next) = next {
            syllables[index + 1] = next;
        }
        result.push(current);
    }
    result
}

fn assemble_changed_hangul(processed: Vec<Syllable>, not_hangul: Vec<(usize, char)>) -> String {
    let mut changed: Vec<String> = processed
        .iter()
        .map(|s| combine_character(&s.choseong, &s.jungseong, &s.jongseong))
        .collect();
    for (index, syllable) in not_hangul {
        let position = index.min(changed.len());
        changed.insert(position, syllable.to_string());
    }
    changed.concat()
}

fn apply_rules(
    current_syllable: &Syllable,
    next_syllable: Option<Syllable>,
    index: usize,
    phrase: &[char],
    hard_conversion: bool,
) -> (Syllable, Option<Syllable>) {
    let mut current = current_syllable.clone();
    let mut next = next_syllable;

    if let Some(next_syllable) = next.as_mut() {
        if hard_conversion {
            transform_hard_conversion(&current, next_syllable);
        }
        transform16th(&mut current, next_syllable, index, phrase);
        transform17th(&mut current, next_syllable);
        transform19th(&current, next_syllable);
        transform_nl_assimilation(&mut current, next_syllable);
        transform18th(&mut current, next_syllable);
        transform20th(&mut current, next_syllable);
    }
    transform12th(&mut current, next.as_mut());
    if let Some(next_syllable) = next.as_mut() {
        transform13_and_14th(&mut current, next_syllable);
    }
    transform9_and_10_and_11th(&mut current, next.as_ref());

    (current, next)
}

// --------------------------- transform 12th --------------------------------

fn replace_batchim_h(syllable: &Syllable) -> String {
    syllable.jongseong.replacen("ㅎ", "", 1)
}

fn transform12th(current: &mut Syllable, mut next: Option<&mut Syllable>) {
    if current.jongseong.is_empty() {
        return;
    }
    if contains(&BATCHIM_H, &current.jongseong) {
        if let Some(next) = next.as_deref_mut() {
            handle_next_choseong_is_gdjs(current, next);
            handle_next_choseong_is_n(current, next);
            handle_next_choseong_is_ieung(current, next);
        } else {
            current.jongseong = replace_batchim_h(current);
        }
    }
    handle_next_choseong_is_h(current, next);
}

fn handle_next_choseong_is_gdjs(current: &mut Syllable, next: &mut Syllable) {
    if ["ㄱ", "ㄷ", "ㅈ", "ㅅ"].contains(&next.choseong.as_str()) {
        next.choseong = lookup(&BATCHIM_H_PRON, &next.choseong)
            .unwrap()
            .to_string();
        current.jongseong = replace_batchim_h(current);
    }
}

fn handle_next_choseong_is_n(current: &mut Syllable, next: &mut Syllable) {
    if next.choseong == "ㄴ" && ["ㄴㅎ", "ㄹㅎ"].contains(&current.jongseong.as_str()) {
        current.jongseong = replace_batchim_h(current);
    }
}

fn handle_next_choseong_is_ieung(current: &mut Syllable, next: &mut Syllable) {
    if next.choseong == EUNGGA_EOMNEUN_JAEUM {
        if ["ㄴㅎ", "ㄹㅎ"].contains(&current.jongseong.as_str()) {
            current.jongseong = replace_batchim_h(current);
        } else {
            current.jongseong.clear();
        }
    } else {
        current.jongseong = replace_batchim_h(current);
    }
}

fn handle_next_choseong_is_h(current: &mut Syllable, next: Option<&mut Syllable>) {
    if !contains(&FIRST_SOUND_H, &current.jongseong) {
        return;
    }
    if let Some(next) = next {
        if next.choseong == "ㅎ" {
            next.choseong = lookup(&FIRST_SOUND_H_PRON, &current.jongseong)
                .unwrap()
                .to_string();
            if current.jongseong.chars().count() == 1 {
                current.jongseong.clear();
            } else {
                current.jongseong = current.jongseong.chars().next().unwrap().to_string();
            }
        }
    }
}

// ------------------------ transform 13th and 14th --------------------------

fn transform13_and_14th(current: &mut Syllable, next: &mut Syllable) {
    if !(!current.jongseong.is_empty() && next.choseong == EUNGGA_EOMNEUN_JAEUM) {
        return;
    }
    handle_single_or_double_batchim(current, next);
    handle_double_cluster_batchim(current, next);
}

fn handle_single_or_double_batchim(current: &mut Syllable, next: &mut Syllable) {
    let chars: Vec<char> = current.jongseong.chars().collect();
    let is_single = chars.len() == 1;
    let is_double = chars.len() == 2 && chars[0] == chars[1];
    if !current.jongseong.is_empty()
        && current.jongseong != "ㅇ"
        && (is_single || is_double)
    {
        next.choseong = current.jongseong.clone();
        current.jongseong.clear();
    }
}

fn handle_double_cluster_batchim(current: &mut Syllable, next: &mut Syllable) {
    let chars: Vec<char> = current.jongseong.chars().collect();
    if chars.len() == 2 && chars[0] != chars[1] {
        let second = chars[1];
        next.choseong = if second == 'ㅅ' {
            "ㅆ".to_string()
        } else {
            second.to_string()
        };
        current.jongseong = current.jongseong.replacen(second, "", 1);
    }
}

// --------------------------- transform 16th --------------------------------

fn transform16th(
    current: &mut Syllable,
    next: &mut Syllable,
    index: usize,
    phrase: &[char],
) {
    if !(!current.jongseong.is_empty() && next.choseong == EUNGGA_EOMNEUN_JAEUM) {
        return;
    }
    // es-hangul builds `phrase[index - 1] + phrase[index]`; at index 0 the
    // first operand is `undefined`, which never matches a jamo name.
    let combined = if index == 0 {
        format!("undefined{}", phrase.first().copied().unwrap_or('\0'))
    } else {
        let mut combined = String::new();
        combined.push(phrase[index - 1]);
        combined.push(phrase[index]);
        combined
    };
    handle_special_hangul_characters(current, next, &combined);
    handle_hangul_characters(current, next, &combined);
}

fn handle_special_hangul_characters(
    current: &mut Syllable,
    next: &mut Syllable,
    combined: &str,
) {
    if contains(&SPECIAL_JAMO, combined) {
        // es-hangul assigns `undefined` here if the jongseong is absent from
        // the map; use an empty choseong instead of a broken value.
        next.choseong = lookup(&SPECIAL_JAMO_PRON, &current.jongseong)
            .unwrap_or("")
            .to_string();
        current.jongseong.clear();
    }
}

fn handle_hangul_characters(current: &mut Syllable, next: &mut Syllable, combined: &str) {
    if contains(&NAMED_JAMO, combined) {
        next.choseong = current.jongseong.clone();
        if current.jongseong != EUNGGA_EOMNEUN_JAEUM {
            current.jongseong.clear();
        }
    }
}

// --------------------------- transform 17th --------------------------------

fn transform17th(current: &mut Syllable, next: &mut Syllable) {
    if next.jungseong != "ㅣ" {
        return;
    }
    handle_choseong_is_ieung(current, next);
    handle_choseong_is_h_and_d(current, next);
}

fn handle_choseong_is_ieung(current: &mut Syllable, next: &mut Syllable) {
    if next.choseong == "ㅇ" {
        if let Some(pronunciation) = lookup(&EUM_UI_DONGHWA, &current.jongseong) {
            next.choseong = pronunciation.to_string();
            current.jongseong = if current.jongseong == "ㄹㅌ" {
                "ㄹ".to_string()
            } else {
                String::new()
            };
        }
    }
}

fn handle_choseong_is_h_and_d(current: &mut Syllable, next: &mut Syllable) {
    if next.choseong == "ㅎ" && current.jongseong == "ㄷ" {
        next.choseong = "ㅊ".to_string();
        current.jongseong.clear();
    }
}

// --------------------------- transform 18th --------------------------------

fn transform18th(current: &mut Syllable, next: &Syllable) {
    if current.jongseong.is_empty() || !["ㄴ", "ㅁ"].contains(&next.choseong.as_str()) {
        return;
    }
    if contains(&BINUM_IEUNG, &current.jongseong) {
        current.jongseong = "ㅇ".to_string();
    }
    if contains(&BINUM_N, &current.jongseong) {
        current.jongseong = "ㄴ".to_string();
    }
    if contains(&BINUM_M, &current.jongseong) {
        current.jongseong = "ㅁ".to_string();
    }
}

// --------------------------- transform 19th --------------------------------

fn transform19th(current: &Syllable, next: &mut Syllable) {
    if contains(&JAEUM_DONGHWA_N, &current.jongseong) && next.choseong == "ㄹ" {
        next.choseong = "ㄴ".to_string();
    }
}

// --------------------------- transform 20th --------------------------------

fn transform20th(current: &mut Syllable, next: &mut Syllable) {
    // main condition
    if current.jongseong == "ㄴ" && next.choseong == "ㄹ" {
        current.jongseong = "ㄹ".to_string();
    }
    // supplementary condition (uses the updated current)
    if next.choseong == "ㄴ"
        && (current.jongseong == "ㄹ" || ["ㄹㅎ", "ㄹㅌ"].contains(&current.jongseong.as_str()))
    {
        next.choseong = "ㄹ".to_string();
    }
}

// --------------------- transform 9th, 10th and 11th ------------------------

fn transform9_and_10_and_11th(current: &mut Syllable, next: Option<&Syllable>) {
    let is_word_end = !current.jongseong.is_empty() && next.is_none();
    let is_before_consonant = !current.jongseong.is_empty()
        && next.map(|n| n.choseong != EUNGGA_EOMNEUN_JAEUM).unwrap_or(true);
    if is_word_end || is_before_consonant {
        if let Some(representative) = lookup(&BATCHIM_REPRESENTATIVE, &current.jongseong) {
            current.jongseong = representative.to_string();
        }
    }
}

// ------------------------ transform hard conversion ------------------------

fn transform_hard_conversion(current: &Syllable, next: &mut Syllable) {
    if lookup(&DOEN_SORI, &next.choseong).is_none() {
        return;
    }
    if contains(&JAEUMGUN_SIMPLIFICATION, &next.jongseong) {
        return;
    }
    let condition_23 = contains(&DOEN_SORI_BATCHIM, &current.jongseong);
    let condition_24_25 = contains(&EOGAN_BATCHIM, &current.jongseong) && next.choseong != "ㅂ";
    if condition_23 || condition_24_25 {
        next.choseong = lookup(&DOEN_SORI, &next.choseong).unwrap().to_string();
    }
}

// ------------------------ transform NL assimilation ------------------------

fn transform_nl_assimilation(current: &mut Syllable, next: &mut Syllable) {
    let condition = !current.jongseong.is_empty()
        && next.choseong == EUNGGA_EOMNEUN_JAEUM
        && contains(&FOLLOW_VOWELS, &next.jungseong);
    let is_i = next.choseong == EUNGGA_EOMNEUN_JAEUM
        && next.jungseong == "ㅣ"
        && next.jongseong.is_empty()
        && !contains(&JAEUMGUN_SIMPLIFICATION, &current.jongseong);
    if !condition || is_i {
        return;
    }
    apply_nl_assimilation(current, next);
}

fn apply_nl_assimilation(current: &mut Syllable, next: &mut Syllable) {
    if contains(&LEAD_VOWELS, &current.jungseong) {
        if contains(&NL_N_CHANGE, &current.jongseong) {
            if current.jongseong == "ㄱ" {
                current.jongseong = "ㅇ".to_string();
            }
            next.choseong = "ㄴ".to_string();
        }
        if contains(&NL_R_CHANGE, &current.jongseong) {
            next.choseong = "ㄹ".to_string();
        }
    } else if contains(&JAEUMGUN_SIMPLIFICATION, &current.jongseong) {
        current.jongseong = lookup(&JAEUMGUN_SIMPLIFICATION_RESULT, &current.jongseong)
            .unwrap()
            .to_string();
    } else {
        next.choseong = current.jongseong.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::romanize;

    fn check(cases: &[(&str, &str)]) {
        for (input, expected) in cases {
            assert_eq!(
                romanize(input).as_deref(),
                Some(*expected),
                "romanize({input:?})"
            );
        }
    }

    #[test]
    fn empty_and_whitespace_return_none() {
        assert_eq!(romanize(""), None);
        assert_eq!(romanize("   "), None);
        assert_eq!(romanize("\t\n"), None);
    }

    #[test]
    fn simple_words() {
        check(&[
            ("안녕하세요", "annyeonghaseyo"),
            ("한국", "hanguk"),
            ("한글", "hangeul"),
            ("서울", "seoul"),
            ("사랑", "sarang"),
        ]);
    }

    #[test]
    fn non_hangul_passes_through() {
        check(&[
            ("abc", "abc"),
            ("안녕, 세계!", "annyeong, segye!"),
            ("123", "123"),
            ("a 안녕", "a annyeong"),
            ("안녕 世界", "annyeong 世界"),
        ]);
    }

    #[test]
    fn jamo_input_is_romanized() {
        // Single jamo that can be a choseong/vowel are romanized; other jamo
        // pass through unchanged, as in es-hangul.
        check(&[("ㄱ", "g"), ("ㅏ", "a"), ("ㄳ", "ㄳ")]);
    }

    #[test]
    fn sound_change_rules() {
        check(&[
            ("국밥", "gukbap"),
            ("신라", "silla"),
            ("종로", "jongno"),
            ("압구정", "apgujeong"),
            ("학여울", "hangnyeoul"),
            ("값", "gap"),
            ("닭", "dak"),
            ("삶", "sam"),
            ("꽃", "kkot"),
            ("있다", "itda"),
            ("없어", "eopsseo"),
        ]);
    }

    /// Representative sample of expected values generated with es-hangul
    /// v2.3.8 (every 97th syllable, deterministic random 2-5 syllable strings,
    /// and words that exercise the sound-change rules).
    #[test]
    fn representative_corpus_matches_es_hangul() {
        check(&[
        ("가", "ga"),
        ("걡", "gyael"),
        ("곂", "gyeop"),
        ("괣", "gwael"),
        ("궄", "guk"),
        ("귥", "gyuk"),
        ("깆", "git"),
        ("꺧", "kkyaet"),
        ("꼈", "kkyeot"),
        ("꽩", "kkwaen"),
        ("꿊", "kkup"),
        ("뀫", "kkyuk"),
        ("낌", "kkim"),
        ("냭", "nyaek"),
        ("녎", "nyeop"),
        ("놯", "nwa"),
        ("눐", "nul"),
        ("뉱", "nwit"),
        ("닒", "nim"),
        ("댳", "dyat"),
        ("뎔", "dyeol"),
        ("돵", "dwang"),
        ("둖", "dun"),
        ("뒷", "dwit"),
        ("딘", "din"),
        ("땹", "ttyap"),
        ("뗚", "ttyeok"),
        ("똻", "ttwal"),
        ("뚜", "ttu"),
        ("뛽", "ttwil"),
        ("띞", "ttuip"),
        ("랿", "ryal"),
        ("렠", "rek"),
        ("뢁", "rwak"),
        ("룢", "ryot"),
        ("륃", "rwit"),
        ("릤", "ruit"),
        ("먅", "myan"),
        ("멦", "mep"),
        ("뫇", "mwak"),
        ("묨", "myom"),
        ("뮉", "mwik"),
        ("믪", "muip"),
        ("뱋", "bae"),
        ("벬", "bel"),
        ("봍", "bot"),
        ("뵮", "byom"),
        ("뷏", "bwet"),
        ("븰", "buil"),
        ("뺑", "ppaeng"),
        ("뻲", "ppen"),
        ("뽓", "ppot"),
        ("뾴", "ppyon"),
        ("쀕", "ppwep"),
        ("쁶", "ppuik"),
        ("샗", "sael"),
        ("세", "se"),
        ("솙", "sol"),
        ("쇺", "soep"),
        ("쉛", "swel"),
        ("슼", "seuk"),
        ("쌝", "ssaek"),
        ("썾", "sseot"),
        ("쏟", "ssot"),
        ("쑀", "ssoet"),
        ("쒡", "sswen"),
        ("씂", "sseup"),
        ("앣", "aek"),
        ("엄", "eom"),
        ("옥", "ok"),
        ("욆", "oep"),
        ("웧", "wo"),
        ("읈", "eul"),
        ("잩", "jat"),
        ("젊", "jeom"),
        ("졫", "jyet"),
        ("죌", "joel"),
        ("줭", "jwong"),
        ("즎", "jeun"),
        ("짯", "jjat"),
        ("쩐", "jjeon"),
        ("쪱", "jjyep"),
        ("쬒", "jjoek"),
        ("쭳", "jjwol"),
        ("쯔", "jjeu"),
        ("찵", "chal"),
        ("첖", "chyaep"),
        ("쳷", "chyel"),
        ("쵘", "chwaek"),
        ("춹", "chwok"),
        ("츚", "chyut"),
        ("칻", "kat"),
        ("컜", "kyaet"),
        ("켽", "kyen"),
        ("쾞", "kwaep"),
        ("쿿", "kwok"),
        ("큠", "kyum"),
        ("탁", "tak"),
        ("턢", "tyaep"),
        ("톃", "tyeo"),
        ("퇤", "twael"),
        ("퉅", "tut"),
        ("튦", "tyum"),
        ("팇", "tit"),
        ("퍨", "pyael"),
        ("평", "pyeong"),
        ("퐪", "pwaen"),
        ("풋", "put"),
        ("퓬", "pyun"),
        ("핍", "pip"),
        ("햮", "hyaek"),
        ("혏", "hyeol"),
        ("홰", "hwae"),
        ("훑", "hul"),
        ("휲", "hwip"),
        ("힓", "hil"),
        ("잣듞쀚퐷픃", "jatdeukppwetpwaetpyu"),
        ("좲퓳", "jwaempyul"),
        ("뻗싩꿊쒅믱", "ppeotsilkkupsswonmuing"),
        ("졭쐉뮠", "jyetsswangmwik"),
        ("벃윙", "byaewing"),
        ("뎣홺궈췌", "dyeothwaemgwochwe"),
        ("뷐랚능", "bwekraengneung"),
        ("뛦꾊쥤", "ttwepkkoemjwit"),
        ("쫰넿꿜퐫콲", "jjwangnekkwolpwaetkwak"),
        ("쒖셿푐픝", "sswotsyelpoempeut"),
        ("깞졍짱쌔온", "kkapjyeongjjangssaeon"),
        ("챁켠쯭꺜", "chatkyeonjjeutkkyak"),
        ("렙팗쐑층풆", "reppalsswaekcheungpup"),
        ("잼삂쵉", "jaemppuipchwaek"),
        ("귷갫츎", "gyukaelchyum"),
        ("챎윱낍뵧쯥", "chaelmyupkkipbyokjjeup"),
        ("릷벁", "rilbyaet"),
        ("끐뭾", "kkeulmwep"),
        ("컦뎐쌰", "keokdyeonssya"),
        ("덼쏳톦쮕샀", "delssotonjjwengsat"),
        ("턞텎웼", "tyaemtekkwet"),
        ("햸해댅콕큉", "hyaelhaedaenkokkwing"),
        ("녀즎", "nyeojeun"),
        ("낸푔썮예줺", "naenpoetsseonyejwen"),
        ("젍쯐갾퍱긭", "jeoljjyukgyanpyaepguit"),
        ("끟퍯췕쉪꼱", "kkeupyaelchwekswepkkon"),
        ("뛄꺼튇", "ttwolkkeotwit"),
        ("칤쯸", "chiljjuil"),
        ("옒뿸퍃", "yemppwompae"),
        ("숅렛꿍릋쬬", "syokretkkungneutjjyo"),
        ("묍뺇짟", "moepppaeljjak"),
        ("볰젤퇿뉟", "byekjeltoemnwit"),
        ("됭퇳밓훧", "doengtwaenmihwot"),
        ("괶턘폀곬붬", "goektyaenpyeolgolbwom"),
        ("캄댂", "kamdaek"),
        ("끘믵톩줈", "kkeunmuittokjul"),
        ("짇햡쨩", "jityapjjyang"),
        ("띢궨꾰", "ttikgwenkkyot"),
        ("롅뒰", "ryendwil"),
        ("뗚쁆", "ttyeokppyum"),
        ("쨥컴뺟걗", "jjyapkeomppyatgyaek"),
        ("춷뷟쾛", "chwotbwilkwael"),
        ("휵졤늤", "hyukjyemneut"),
        ("쒅쀁퉺룀컃", "sswonppwottwetroemkyat"),
        ("큐샏봞쬛", "kyusaetbwapjjoel"),
        ("캟쩢착돽앇", "kaeljjeotchakdwaegak"),
        ("멫롥헿틻", "metrolketil"),
        ("퇵쯚퀳옦쇂", "toekjjeunkweokswap"),
        ("쨞홂탍", "jjyamhomtal"),
        ("읂턔뀇깐콛", "euntyaekkwetkkankot"),
        ("썶뿶얁햣", "sseopppworyanchyat"),
        ("혔낋띏", "hyeotkkilttuil"),
        ("렃밢뱔뮺쇕", "reotbapbyalmyutswaep"),
        ("탴좐쭅", "taekjwanjjyot"),
        ("팠뚲", "patttut"),
        ("괥췑탪", "gwaelchwentaep"),
        ("겉퐲", "geotpwaep"),
        ("냨춖홡힄", "nyakchukhwalhuik"),
        ("늧볍솑", "neutbyeopson"),
        ("긟섕콑", "guilsyaengkyet"),
        ("안녕하세요", "annyeonghaseyo"),
        ("한국", "hanguk"),
        ("한글", "hangeul"),
        ("서울", "seoul"),
        ("사랑", "sarang"),
        ("국밥", "gukbap"),
        ("신라", "silla"),
        ("종로", "jongno"),
        ("압구정", "apgujeong"),
        ("학여울", "hangnyeoul"),
        ("값", "gap"),
        ("닭", "dak"),
        ("삶", "sam"),
        ("꽃", "kkot"),
        ("있다", "itda"),
        ("없어", "eopsseo"),
        ("읽다", "ikda"),
        ("밝히다", "balkida"),
        ("좋다", "jota"),
        ("놓고", "noko"),
        ("많다", "manta"),
        ("싫어", "sireo"),
        ("닭이", "dalgi"),
        ("값이", "gapssi"),
        ("삶이", "salmi"),
        ("꽃이", "kkochi"),
        ("있어", "isseo"),
        ("없이", "eopssi"),
        ("깻잎", "kkaennip"),
        ("나뭇잎", "namunnip"),
        ("베갯잇", "begaennit"),
        ("도리깻열", "dorikkaennyeol"),
        ("뒷윷", "dwinnyut"),
        ("전역", "jeonyeok"),
        ]);
    }

    #[test]
    fn exception_words() {
        check(&[("깻잎", "kkaennip"), ("나뭇잎", "namunnip"), ("전역", "jeonyeok")]);
    }

    /// Exhaustive differential check against es-hangul.
    ///
    /// Generate a corpus (all 11,172 syllables plus random 2-5 syllable
    /// strings) as `input<TAB>expected` lines, then run:
    ///
    /// ```text
    /// KO_DIFF_CORPUS=<path> cargo test -p lyrics-romanization -- --ignored differential
    /// ```
    #[test]
    #[ignore]
    fn differential_against_es_hangul() {
        let Ok(path) = std::env::var("KO_DIFF_CORPUS") else {
            return;
        };
        let corpus = std::fs::read_to_string(&path).expect("read corpus");
        let mut total = 0usize;
        let mut mismatches = 0usize;
        for line in corpus.lines() {
            if line.is_empty() {
                continue;
            }
            let (input, expected) = line.split_once('\t').expect("tab-separated corpus line");
            // The public API intentionally returns None for whitespace-only
            // input, whereas es-hangul returns the whitespace unchanged.
            if input.trim().is_empty() {
                continue;
            }
            total += 1;
            let actual = romanize(input).unwrap_or_default();
            if actual != expected {
                mismatches += 1;
                if mismatches <= 20 {
                    eprintln!("MISMATCH {input:?}: expected {expected:?}, got {actual:?}");
                }
            }
        }
        eprintln!("checked {total} cases, {mismatches} mismatches");
        assert_eq!(mismatches, 0);
    }
}
