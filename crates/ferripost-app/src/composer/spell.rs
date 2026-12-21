//! Pluggable spellchecking for the composer.
//!
//! [`SpellChecker`] is the seam for a macOS `NSSpellChecker` / `spellbook`
//! backend: object-safe, `Send + Sync`, DE+EN. The tokenizer ports the
//! renderer's word/skip regexes; URLs and mail addresses are never checked.
//! German clitics are stripped before lookup (`geht's` → `geht`,
//! `geht’s` → `geht`) so the stem is checked against the dictionary.
//! Misspelled spans feed the squiggle underlines of the rich editor.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Words start and end with a letter; inside, apostrophe (geht's, don't)
/// and hyphen (E-Mail-Adresse) are allowed. (Port of `WORD_RE`.)
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{L}\p{M}](?:[\p{L}\p{M}'’-]*[\p{L}\p{M}])?").expect("valid word regex")
});

/// URLs and mail addresses are not checked — their fragments would almost
/// always be false positives. (Port of `SKIP_RE`.)
static SKIP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://|www\.)\S+|\S+@\S+\.\S+").expect("valid skip regex")
});

/// A word token with its **char** offsets in the checked text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpellMark {
    pub word: String,
    pub start: usize,
    pub end: usize,
}

/// Strips a German clitic from a word form: `geht's` → `geht`,
/// `geht’s` → `geht`. Stems shorter than two chars are left untouched.
pub fn strip_german_clitic(word: &str) -> &str {
    for suffix in ["'s", "’s"] {
        if let Some(stem) = word.strip_suffix(suffix)
            && stem.chars().count() >= 2
            && stem
                .chars()
                .all(|c| c.is_alphabetic() || c == '-' || c == '\'')
        {
            return stem;
        }
    }
    word
}

/// Splits text into checkable word tokens with char offsets.
pub fn tokenize_words(text: &str) -> Vec<SpellMark> {
    let excluded: Vec<Range<usize>> = SKIP_RE.find_iter(text).map(|m| m.range()).collect();
    let mut tokens = Vec::new();
    for m in WORD_RE.find_iter(text) {
        let word = m.as_str();
        let char_len = word.chars().count();
        if !(2..=80).contains(&char_len) {
            continue;
        }
        let byte_range = m.range();
        if excluded
            .iter()
            .any(|e| byte_range.start < e.end && byte_range.end > e.start)
        {
            continue;
        }
        let start = text[..byte_range.start].chars().count();
        tokens.push(SpellMark {
            word: word.to_owned(),
            start,
            end: start + char_len,
        });
    }
    tokens
}

/// The spellcheck backend seam. Ready for macOS `NSSpellChecker` or a
/// `spellbook` dictionary; implementations must be `Send + Sync` so the
/// checker can live next to the GPUI views.
pub trait SpellChecker: Send + Sync {
    /// `true` when the word is spelled correctly (DE+EN dictionaries).
    fn check_word(&self, word: &str) -> bool;
    /// Orthographic suggestions for a misspelled word.
    fn suggest(&self, word: &str) -> Vec<String>;
}

/// Cache spelling results, suggestions and ignored words for the session.
#[derive(Default)]
pub struct SpellSession {
    verdicts: HashMap<String, bool>,
    ignored: HashSet<String>,
    suggestions: HashMap<String, Vec<String>>,
}

impl SpellSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ignore_word(&mut self, word: &str) {
        self.ignored.insert(word.to_owned());
    }

    pub fn is_ignored(&self, word: &str) -> bool {
        self.ignored.contains(word)
    }

    /// Checks the text and returns the misspelled tokens (squiggle spans).
    /// German clitics are stripped before the dictionary lookup; the reported
    /// span always covers the original word form.
    pub fn find_misspellings(&mut self, text: &str, checker: &dyn SpellChecker) -> Vec<SpellMark> {
        let tokens = tokenize_words(text);
        for token in &tokens {
            if self.verdicts.contains_key(&token.word) {
                continue;
            }
            let stem = strip_german_clitic(&token.word);
            let correct = checker.check_word(stem);
            self.verdicts.insert(token.word.clone(), correct);
        }
        tokens
            .into_iter()
            .filter(|token| {
                self.verdicts.get(&token.word) == Some(&false) && !self.is_ignored(&token.word)
            })
            .collect()
    }

    /// Cached suggestions for a word (checked form: clitic-stripped).
    pub fn suggestions_for(&mut self, word: &str, checker: &dyn SpellChecker) -> Vec<String> {
        let stem = strip_german_clitic(word).to_owned();
        if let Some(cached) = self.suggestions.get(&stem) {
            return cached.clone();
        }
        let suggestions = checker.suggest(&stem);
        self.suggestions.insert(stem, suggestions.clone());
        suggestions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestChecker {
        known: HashSet<String>,
    }

    impl TestChecker {
        fn new(words: &[&str]) -> Self {
            Self {
                known: words.iter().map(|w| w.to_lowercase()).collect(),
            }
        }
    }

    impl SpellChecker for TestChecker {
        fn check_word(&self, word: &str) -> bool {
            self.known.contains(&word.to_lowercase())
        }

        fn suggest(&self, word: &str) -> Vec<String> {
            let prefix: String = word.to_lowercase().chars().take(2).collect();
            self.known
                .iter()
                .filter(|candidate| candidate.starts_with(&prefix))
                .cloned()
                .collect()
        }
    }

    /// Char-offset slice of a test string.
    fn char_slice(text: &str, start: usize, end: usize) -> String {
        text.chars().skip(start).take(end - start).collect()
    }

    #[test]
    fn german_clitic_stripping() {
        assert_eq!(strip_german_clitic("geht's"), "geht");
        assert_eq!(strip_german_clitic("geht’s"), "geht");
        assert_eq!(strip_german_clitic("Haus"), "Haus");
        assert_eq!(strip_german_clitic("a's"), "a's");
        assert_eq!(strip_german_clitic("don't"), "don't");
        assert_eq!(strip_german_clitic("E-Mail-Adresse"), "E-Mail-Adresse");
    }

    #[test]
    fn tokenizer_skips_urls_and_addresses() {
        let tokens = tokenize_words(
            "Geht's das? siehe https://ferripost.example/x und ferris@ferripost.example oder www.ferripost.example",
        );
        let words: Vec<&str> = tokens.iter().map(|t| t.word.as_str()).collect();
        assert_eq!(words, ["Geht's", "das", "siehe", "und", "oder"]);
        // Char offsets, not byte offsets.
        let first = &tokens[0];
        assert_eq!((first.start, first.end), (0, 6));
        assert_eq!(char_slice("Geht's das", first.start, first.end), "Geht's");
    }

    #[test]
    fn tokenizer_bounds_and_hyphens() {
        assert!(tokenize_words("a").is_empty());
        let long = "x".repeat(81);
        assert!(tokenize_words(&long).is_empty());
        let tokens = tokenize_words("E-Mail-Adresse");
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].word, "E-Mail-Adresse");
    }

    #[test]
    fn misspellings_use_clitic_stem_and_report_original_span() {
        let checker = TestChecker::new(&["geht", "das", "haus"]);
        let mut session = SpellSession::new();
        let text = "Geht's das Haus qxz";
        let marks = session.find_misspellings(text, &checker);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].word, "qxz");
        assert_eq!(char_slice(text, marks[0].start, marks[0].end), "qxz");
        // "Geht's" was checked as "geht" and accepted.
        assert!(!marks.iter().any(|m| m.word == "Geht's"));
    }

    #[test]
    fn ignored_words_and_cached_suggestions() {
        let checker = TestChecker::new(&["haus", "haut", "geht"]);
        let mut session = SpellSession::new();
        let marks = session.find_misspellings("qxz", &checker);
        assert_eq!(marks.len(), 1);
        session.ignore_word("qxz");
        assert!(session.find_misspellings("qxz", &checker).is_empty());
        // "hauser" is unknown; its two-char prefix matches known words.
        let suggestions = session.suggestions_for("hauser", &checker);
        assert!(!suggestions.is_empty());
        assert!(suggestions.iter().all(|s| s.starts_with("ha")));
        // Second call hits the cache and returns the same list.
        assert_eq!(session.suggestions_for("hauser", &checker), suggestions);
    }
}
