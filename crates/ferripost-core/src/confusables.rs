//! Detect homoglyphs, mixed scripts and invisible characters.
//!
//! Classic tricks in phishing and spam mails: "pаypal.com" with a Cyrillic
//! "а", "Rechnung" with zero-width spaces between the letters to beat spam
//! filters, "rechnung\u{202E}fdp.exe" with a direction override. NFKC folding uses
//! `icu_normalizer` (the same ICU data the `url` crate's IDNA uses); script
//! detection uses `unicode-script`.

use icu_normalizer::ComposingNormalizer;
use unicode_script::{Script as UnicodeScript, UnicodeScript as _};

/// The script a letter belongs to, for mixing checks.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Script {
    Latin,
    Cyrillic,
    Greek,
    Other,
}

/// Script of a single letter; `None` for non-letters. (`char::is_alphabetic`
/// is the Unicode Alphabetic property, a close superset of `\p{L}`.)
pub fn script_of(c: char) -> Option<Script> {
    if !c.is_alphabetic() {
        return None;
    }
    match c.script() {
        UnicodeScript::Latin => Some(Script::Latin),
        UnicodeScript::Cyrillic => Some(Script::Cyrillic),
        UnicodeScript::Greek => Some(Script::Greek),
        _ => Some(Script::Other),
    }
}

/// Cyrillic and Greek characters that look confusingly like Latin ones
/// (excerpt from Unicode confusables.txt, limited to what is common in
/// mails), mapped to their Latin look-alike.
fn confusable_to_latin(c: char) -> Option<char> {
    match c {
        'а' => Some('a'),
        'в' => Some('b'),
        'с' => Some('c'),
        'ԁ' => Some('d'),
        'е' => Some('e'),
        'ё' => Some('e'),
        'һ' => Some('h'),
        'і' => Some('i'),
        'ї' => Some('i'),
        'ј' => Some('j'),
        'к' => Some('k'),
        'ӏ' => Some('l'),
        'м' => Some('m'),
        'н' => Some('h'),
        'о' => Some('o'),
        'р' => Some('p'),
        'ԛ' => Some('q'),
        'г' => Some('r'),
        'ѕ' => Some('s'),
        'т' => Some('t'),
        'у' => Some('y'),
        'ԝ' => Some('w'),
        'х' => Some('x'),
        'ү' => Some('y'),
        'А' => Some('a'),
        'В' => Some('b'),
        'С' => Some('c'),
        'Е' => Some('e'),
        'Н' => Some('h'),
        'І' => Some('i'),
        'Ј' => Some('j'),
        'К' => Some('k'),
        'М' => Some('m'),
        'О' => Some('o'),
        'Р' => Some('p'),
        'Ѕ' => Some('s'),
        'Т' => Some('t'),
        'Х' => Some('x'),
        'Ү' => Some('y'),
        'α' => Some('a'),
        'ε' => Some('e'),
        'ι' => Some('i'),
        'κ' => Some('k'),
        'ν' => Some('v'),
        'ο' => Some('o'),
        'ρ' => Some('p'),
        'τ' => Some('t'),
        'υ' => Some('u'),
        'χ' => Some('x'),
        'Α' => Some('a'),
        'Β' => Some('b'),
        'Ε' => Some('e'),
        'Ζ' => Some('z'),
        'Η' => Some('h'),
        'Ι' => Some('i'),
        'Κ' => Some('k'),
        'Μ' => Some('m'),
        'Ν' => Some('n'),
        'Ο' => Some('o'),
        'Ρ' => Some('p'),
        'Τ' => Some('t'),
        'Υ' => Some('y'),
        'Χ' => Some('x'),
        _ => None,
    }
}

/// A word mixes Latin with Cyrillic/Greek letters — practically never in real
/// language, typical for deception ("Pаypal"). Purely Cyrillic/Greek words
/// are inconspicuous.
pub fn is_mixed_script_word(word: &str) -> bool {
    let mut latin = false;
    let mut lookalike = false;
    for c in word.chars() {
        match script_of(c) {
            Some(Script::Latin) => latin = true,
            Some(Script::Cyrillic | Script::Greek) => lookalike = true,
            _ => {}
        }
        if latin && lookalike {
            return true;
        }
    }
    false
}

/// Combining marks (general category M), so words are not split at their
/// diacritics. Covers the combining blocks in common use plus the broader
/// Unicode mark ranges.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2
        | 0x05C4..=0x05C5 | 0x05C7 | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x0711 | 0x0730..=0x074A | 0x07A6..=0x07B0 | 0x07EB..=0x07F3
        | 0x0816..=0x0819 | 0x081B..=0x0823 | 0x0825..=0x0827 | 0x0829..=0x082D
        | 0x0859..=0x085B | 0x0897..=0x089F | 0x08CA..=0x0902 | 0x093A | 0x093C
        | 0x0941..=0x0948 | 0x094D | 0x0951..=0x0957 | 0x0962..=0x0963
        | 0x0981 | 0x09BC | 0x09C1..=0x09C4 | 0x09CD | 0x09E2..=0x09E3
        | 0x0A01..=0x0A02 | 0x0A3C | 0x0A41..=0x0A42 | 0x0A47..=0x0A48
        | 0x0A4B..=0x0A4D | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75
        | 0x0ABC | 0x0AC1..=0x0AC5 | 0x0AC7..=0x0AC8 | 0x0ACD
        | 0x0AE2..=0x0AE3 | 0x0B01 | 0x0B3C | 0x0B3F | 0x0B41..=0x0B44
        | 0x0B4D | 0x0B56 | 0x0B62..=0x0B63 | 0x0B82 | 0x0BC0 | 0x0BCD
        | 0x0C00 | 0x0C3E..=0x0C40 | 0x0C46..=0x0C48 | 0x0C4A..=0x0C4D
        | 0x0C55..=0x0C56 | 0x0C62..=0x0C63 | 0x0C81 | 0x0CBC | 0x0CBF
        | 0x0CC6 | 0x0CCC..=0x0CCD | 0x0CE2..=0x0CE3 | 0x0D00..=0x0D01
        | 0x0D3B..=0x0D3C | 0x0D41..=0x0D44 | 0x0D4D | 0x0D62..=0x0D63
        | 0x0DCA | 0x0DD2..=0x0DD4 | 0x0DD6 | 0x0E31 | 0x0E34..=0x0E3A
        | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EB9 | 0x0EBB..=0x0EBC
        | 0x0EC8..=0x0ECD | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39
        | 0x0F71..=0x0F7E | 0x0F80..=0x0F84 | 0x0F86..=0x0F87
        | 0x0F8D..=0x0F97 | 0x0F99..=0x0FBC | 0x0FC6 | 0x102D..=0x1030
        | 0x1032..=0x1037 | 0x1039..=0x103A | 0x103D..=0x103E | 0x1058..=0x1059
        | 0x105E..=0x1060 | 0x1071..=0x1074 | 0x1082 | 0x1085..=0x1086
        | 0x108D | 0x109D | 0x1160..=0x11FF | 0x135D..=0x135F
        | 0x1712..=0x1714 | 0x1732..=0x1734 | 0x1752..=0x1753
        | 0x1772..=0x1773 | 0x17B4..=0x17B5 | 0x17B7..=0x17BD | 0x17C6
        | 0x17C9..=0x17D3 | 0x17DD | 0x180B..=0x180D | 0x1885..=0x1886
        | 0x18A9 | 0x1920..=0x1922 | 0x1927..=0x1928 | 0x1932 | 0x1939..=0x193B
        | 0x1A17..=0x1A18 | 0x1A1B | 0x1A56 | 0x1A58..=0x1A5E | 0x1A60
        | 0x1A62 | 0x1A65..=0x1A6C | 0x1A73..=0x1A7C | 0x1A7F
        | 0x1AB0..=0x1AFF | 0x1B00..=0x1B03 | 0x1B34 | 0x1B36..=0x1B3A
        | 0x1B3C | 0x1B42 | 0x1B6B..=0x1B73 | 0x1B80..=0x1B81
        | 0x1BA2..=0x1BA5 | 0x1BA8..=0x1BA9 | 0x1BAB | 0x1BE6 | 0x1BE8..=0x1BE9
        | 0x1BED | 0x1BEF..=0x1BF1 | 0x1C2C..=0x1C33 | 0x1C36..=0x1C37
        | 0x1CD0..=0x1CD2 | 0x1CD4..=0x1CE0 | 0x1CE2..=0x1CE8 | 0x1CED
        | 0x1CF4 | 0x1CF8..=0x1CF9 | 0x1DC0..=0x1DFF | 0x200C..=0x200D
        | 0x20D0..=0x20FF | 0x302A..=0x302D | 0x3099..=0x309A
        | 0xA66F | 0xA674..=0xA67D | 0xA69E..=0xA69F | 0xA6F0..=0xA6F1
        | 0xA802 | 0xA806 | 0xA80B | 0xA825..=0xA826 | 0xA8C4
        | 0xA8E0..=0xA8F1 | 0xA926..=0xA92D | 0xA947..=0xA951
        | 0xA980..=0xA982 | 0xA9B3 | 0xA9B6..=0xA9B9 | 0xA9BC
        | 0xA9E5 | 0xAA29..=0xAA2E | 0xAA31..=0xAA32 | 0xAA35..=0xAA36
        | 0xAA43 | 0xAA4C | 0xAA7C | 0xAAB0 | 0xAAB2..=0xAAB4
        | 0xAAB7..=0xAAB8 | 0xAABE..=0xAABF | 0xAAC1 | 0xAAEC..=0xAAED
        | 0xAAF6 | 0xABE5 | 0xABE8 | 0xABED | 0xFB1E | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F | 0xFEFF | 0xFFF9..=0xFFFB
        | 0x101FD | 0x102E0 | 0x10376..=0x1037A | 0x10A01..=0x10A03
        | 0x10A05..=0x10A06 | 0x10A0C..=0x10A0F | 0x10A38..=0x10A3A
        | 0x10A3F | 0x10AE5..=0x10AE6 | 0x11001 | 0x11038..=0x11046
        | 0x1107F..=0x11081 | 0x110B3..=0x110B6 | 0x110B9..=0x110BA
        | 0x11100..=0x11102 | 0x11127..=0x1112B | 0x1112D..=0x11134
        | 0x11173 | 0x11180..=0x11181 | 0x111B6..=0x111BE
        | 0x111CA..=0x111CC | 0x1122F..=0x11231 | 0x11234 | 0x11236..=0x11237
        | 0x1123E | 0x112DF | 0x112E3..=0x112EA | 0x11300..=0x11301
        | 0x1133C | 0x11340 | 0x11366..=0x1136C | 0x11370..=0x11374
        | 0x11438..=0x1143F | 0x11442..=0x11444 | 0x11446 | 0x1145E
        | 0x114B3..=0x114B8 | 0x114BA | 0x114BF..=0x114C0
        | 0x114C2..=0x114C3 | 0x115B2..=0x115B5 | 0x115BC..=0x115BD
        | 0x115BF..=0x115C0 | 0x115DC..=0x115DD | 0x11633..=0x1163A
        | 0x1163D | 0x1163F..=0x11640 | 0x116AB | 0x116AD | 0x116B0..=0x116B5
        | 0x116B7 | 0x1171D..=0x1171F | 0x11722..=0x11725
        | 0x11727..=0x1172B | 0x1182F..=0x11837 | 0x11839..=0x1183A
        | 0x1193B..=0x1193C | 0x1193E | 0x11943 | 0x119D4..=0x119D7
        | 0x119DA..=0x119DB | 0x119E0 | 0x11A01..=0x11A0A
        | 0x11A33..=0x11A38 | 0x11A3B..=0x11A3E | 0x11A47 | 0x11A51..=0x11A56
        | 0x11A59..=0x11A5B | 0x11A8A..=0x11A96 | 0x11A98..=0x11A99
        | 0x11C30..=0x11C36 | 0x11C38..=0x11C3D | 0x11C3F | 0x11C92..=0x11CA7
        | 0x11CAA..=0x11CB0 | 0x11CB2..=0x11CB3 | 0x11CB5..=0x11CB6
        | 0x11D31..=0x11D36 | 0x11D3A | 0x11D3C..=0x11D3D
        | 0x11D3F..=0x11D45 | 0x11D47 | 0x11D90..=0x11D91 | 0x11D95
        | 0x11D97 | 0x11EF3..=0x11EF4 | 0x16AF0..=0x16AF4
        | 0x16B30..=0x16B36 | 0x16F4F | 0x16F8F..=0x16F92
        | 0x16FE4 | 0x1BC9D..=0x1BC9E | 0x1D167..=0x1D169
        | 0x1D17B..=0x1D182 | 0x1D185..=0x1D18B | 0x1D1AA..=0x1D1AD
        | 0x1D242..=0x1D244 | 0x1DA00..=0x1DA36 | 0x1DA3B..=0x1DA6C
        | 0x1DA75 | 0x1DA84 | 0x1DA9B..=0x1DA9F | 0x1DAA1..=0x1DAAF
        | 0x1E000..=0x1E006 | 0x1E008..=0x1E018 | 0x1E01B..=0x1E021
        | 0x1E023..=0x1E024 | 0x1E026..=0x1E02A | 0x1E08F
        | 0x1E130..=0x1E136 | 0x1E2AE | 0x1E2EC..=0x1E2EF
        | 0x1E8D0..=0x1E8D6 | 0x1E944..=0x1E94A | 0xE0100..=0xE01EF)
}

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() || is_mark(c)
}

/// Words with mixed scripts (max. `limit`, for display/context), from the
/// NFC-normalised text.
pub fn find_mixed_script_words(text: &str, limit: usize) -> Vec<String> {
    let nfc = ComposingNormalizer::new_nfc().normalize(text);
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, out: &mut Vec<String>| {
        if !current.is_empty() {
            let word = std::mem::take(current);
            if is_mixed_script_word(&word) && !out.contains(&word) {
                out.push(word);
            }
        }
    };
    for c in nfc.chars() {
        if is_word_char(c) {
            current.push(c);
        } else {
            flush(&mut current, &mut out);
            if out.len() >= limit {
                return out;
            }
        }
    }
    flush(&mut current, &mut out);
    out.truncate(limit);
    out
}

/// "Skeleton" of a text: compatibility forms (full-width, mathematical
/// alphabets 𝐩𝐚𝐲) resolved via NFKC, lowercased, homoglyphs mapped to Latin.
pub fn skeleton(text: &str) -> String {
    let nfkc = ComposingNormalizer::new_nfkc().normalize(text);
    let lower = nfkc.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match confusable_to_latin(c) {
            Some(mapped) => out.push(mapped),
            None => out.push(c),
        }
    }
    out
}

/// Domain skeleton, additionally with typical digit/letter tricks (paypa1,
/// g00gle, rnicrosoft, vvells). Only for comparison with brands.
pub fn domain_skeleton(domain: &str) -> String {
    skeleton(domain)
        .replace('0', "o")
        .replace(['1', '|'], "l")
        .replace("rn", "m")
        .replace("vv", "w")
}

/// Does the text contain homoglyphs that become Latin in the skeleton?
pub fn has_confusable_chars(text: &str) -> bool {
    text.chars().any(|c| confusable_to_latin(c).is_some())
}

/// Invisible characters that can hide text from spam filters and readers:
/// zero-width spaces, word joiners, soft hyphens, combining grapheme joiner,
/// invisible operators, Hangul fillers, braille blank, and a mid-text BOM.
const ZERO_WIDTH: &[u32] = &[
    0x00AD, // SOFT HYPHEN
    0x034F, // COMBINING GRAPHEME JOINER
    0x115F, // HANGUL CHOSEONG FILLER
    0x1160, // HANGUL JUNGSEONG FILLER
    0x180E, // MONGOLIAN VOWEL SEPARATOR
    0x200B, // ZERO WIDTH SPACE
    0x2060, // WORD JOINER
    0x2061, // FUNCTION APPLICATION
    0x2062, // INVISIBLE TIMES
    0x2063, // INVISIBLE SEPARATOR
    0x2064, // INVISIBLE PLUS
    0x2800, // BRAILLE PATTERN BLANK
    0x3164, // HANGUL FILLER
    0xFEFF, // ZERO WIDTH NO-BREAK SPACE (BOM)
    0xFFA0, // HALFWIDTH HANGUL FILLER
];
/// Zero-width joiner / non-joiner.
const JOINERS: [u32; 2] = [0x200C, 0x200D];
/// Tag characters (U+E0000..U+E007F) — invisible text hidden in emoji tag
/// sequences; hardened on top of the original implementation, which did not
/// count them.
const TAG_START: u32 = 0xE0000;
const TAG_END: u32 = 0xE007F;
/// Variation selectors (U+FE00..U+FE0F and U+E0100..U+E01EF) — can render
/// text invisibly or alter glyphs to evade filters.
const VARIATION_SELECTORS: [(u32, u32); 2] = [(0xFE00, 0xFE0F), (0xE0100, 0xE01EF)];

fn is_letter(c: char) -> bool {
    c.is_alphabetic()
}

fn is_variation_selector(cp: u32) -> bool {
    VARIATION_SELECTORS
        .iter()
        .any(|&(start, end)| (start..=end).contains(&cp))
}

/// Invisible characters (zero-width spaces, word joiners, soft hyphens,
/// invisible operators, Hangul fillers, braille blank, variation selectors,
/// BOM mid-text, tag characters). ZWJ/ZWNJ only count between two ASCII
/// letters — in emoji sequences and Persian/Indic scripts they are
/// legitimate. With `inside_words` the zero-width characters also only count
/// between letters (HTML newsletters like to pad their preview text with
/// zero-width characters between spaces).
pub fn count_invisible_chars(text: &str, inside_words: bool) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut count = 0;
    for (i, &c) in chars.iter().enumerate() {
        let cp = c as u32;
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        if ZERO_WIDTH.contains(&cp)
            || (TAG_START..=TAG_END).contains(&cp)
            || is_variation_selector(cp)
        {
            if cp == 0xFEFF && i == 0 {
                continue;
            }
            if inside_words && !(prev.is_some_and(is_letter) && next.is_some_and(is_letter)) {
                continue;
            }
            count += 1;
        } else if JOINERS.contains(&cp)
            && prev.is_some_and(|p| p.is_ascii_alphabetic())
            && next.is_some_and(|n| n.is_ascii_alphabetic())
        {
            count += 1;
        }
    }
    count
}

/// Direction controls include U+061C (Arabic Letter Mark).
pub fn has_bidi_controls(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c as u32, 0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_and_mixing() {
        assert_eq!(script_of('a'), Some(Script::Latin));
        assert_eq!(script_of('\u{0430}'), Some(Script::Cyrillic));
        assert_eq!(script_of('\u{03B1}'), Some(Script::Greek));
        assert_eq!(script_of('5'), None);
        assert!(is_mixed_script_word("P\u{0430}ypal"));
        assert!(!is_mixed_script_word("Paypal"));
        assert!(!is_mixed_script_word(
            "\u{043F}\u{0430}\u{0439}\u{043F}\u{0430}\u{043B}"
        ));
        let words = find_mixed_script_words("See P\u{0430}ypal and g\u{043E}\u{043E}gle now", 5);
        assert_eq!(words, vec!["P\u{0430}ypal", "g\u{043E}\u{043E}gle"]);
        assert_eq!(
            find_mixed_script_words("P\u{0430}ypal P\u{0430}ypal", 5).len(),
            1
        );
        assert!(find_mixed_script_words("a P\u{0430}ypal b g\u{043E}\u{043E}gle c", 1).len() == 1);
    }

    #[test]
    fn skeletons_fold_confusables_and_tricks() {
        assert_eq!(skeleton("P\u{0430}ypal"), "paypal");
        assert_eq!(skeleton("Ｐａｙｐａｌ"), "paypal"); // full-width forms
        assert_eq!(domain_skeleton("paypa1.com"), "paypal.com");
        assert_eq!(domain_skeleton("g00gle.com"), "google.com");
        assert_eq!(domain_skeleton("rnicrosoft.com"), "microsoft.com");
        assert_eq!(domain_skeleton("vvells.com"), "wells.com");
        assert!(has_confusable_chars("P\u{0430}ypal"));
        assert!(!has_confusable_chars("Paypal"));
    }

    #[test]
    fn invisible_chars_and_bidi_controls() {
        // Zero-width space between letters counts; a leading BOM does not.
        assert_eq!(count_invisible_chars("Re\u{200B}chnung", false), 1);
        assert_eq!(count_invisible_chars("\u{FEFF}Rechnung", false), 0);
        assert_eq!(count_invisible_chars("a\u{FEFF}b", false), 1);
        // ZWJ between ASCII letters counts; in an emoji sequence it does not.
        assert_eq!(count_invisible_chars("a\u{200D}b", false), 1);
        assert_eq!(
            count_invisible_chars("\u{1F469}\u{200D}\u{1F4BB}", false),
            0
        );
        // inside_words only counts zero-width chars between letters.
        assert_eq!(count_invisible_chars("a \u{200B} b", true), 0);
        assert_eq!(count_invisible_chars("a\u{200B}b", true), 1);
        // Tag characters are counted (hardening over the TS original).
        assert_eq!(count_invisible_chars("a\u{E0041}b", false), 1);
        assert!(has_bidi_controls("rechnung\u{202E}fdp.exe"));
        assert!(has_bidi_controls("x\u{2066}y"));
        assert!(!has_bidi_controls("rechnung.pdf"));
    }

    #[test]
    fn expanded_invisible_char_set_matches_ts() {
        // Soft hyphen.
        assert_eq!(count_invisible_chars("re\u{00AD}chnung", false), 1);
        // Combining grapheme joiner.
        assert_eq!(count_invisible_chars("a\u{034F}b", false), 1);
        // Invisible operators U+2061..U+2064.
        assert_eq!(count_invisible_chars("a\u{2061}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{2062}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{2063}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{2064}b", false), 1);
        // Hangul fillers.
        assert_eq!(count_invisible_chars("a\u{115F}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{1160}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{3164}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{FFA0}b", false), 1);
        // Braille pattern blank.
        assert_eq!(count_invisible_chars("a\u{2800}b", false), 1);
        // Variation selectors.
        assert_eq!(count_invisible_chars("a\u{FE00}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{FE0F}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{E0100}b", false), 1);
        assert_eq!(count_invisible_chars("a\u{E01EF}b", false), 1);
        // Multiple invisible chars in one word.
        assert_eq!(
            count_invisible_chars("R\u{00AD}e\u{200B}c\u{2061}h\u{FE00}nung", false),
            4
        );
        // inside_words still applies to the new chars.
        assert_eq!(count_invisible_chars("a \u{00AD} b", true), 0);
        assert_eq!(count_invisible_chars("a\u{00AD}b", true), 1);
    }
}
