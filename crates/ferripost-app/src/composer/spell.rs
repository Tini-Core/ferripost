//! Pluggable spellchecking for the composer.
//!
//! [`DictionaryChecker`] knows German and English at once: a word is correct
//! when one of the dictionaries has it. The tokenizer ports the
//! renderer's word/skip regexes; URLs and mail addresses are never checked.
//! German clitics are stripped before lookup (`geht's` → `geht`,
//! `geht’s` → `geht`) so the stem is checked against the dictionary.
//! Misspelled spans feed the squiggle underlines of the rich editor.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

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

/// Knows which words are right. [`DictionaryChecker`] is the real one.
pub trait SpellChecker: Send + Sync {
    /// `true` when the word is spelled correctly in German or English.
    fn check_word(&self, word: &str) -> bool;
    /// Corrections for a misspelled word, best first.
    fn suggest(&self, word: &str) -> Vec<String>;
}

/// The Hunspell dictionaries that come with the app. They are loaded with the
/// first word that is checked.
pub struct DictionaryChecker {
    dictionaries: LazyLock<Vec<spellbook::Dictionary>>,
}

impl DictionaryChecker {
    /// The checker of the app.
    pub fn shared() -> Arc<dyn SpellChecker> {
        static SHARED: LazyLock<Arc<DictionaryChecker>> = LazyLock::new(|| {
            Arc::new(DictionaryChecker {
                dictionaries: LazyLock::new(load_dictionaries),
            })
        });
        SHARED.clone()
    }
}

fn load_dictionaries() -> Vec<spellbook::Dictionary> {
    let Some(folder) = dictionary_folder() else {
        return Vec::new();
    };
    let load = |language: &str| {
        let aff = std::fs::read_to_string(folder.join(format!("{language}.aff"))).ok()?;
        let dic = std::fs::read_to_string(folder.join(format!("{language}.dic"))).ok()?;
        spellbook::Dictionary::new(&aff, &dic).ok()
    };
    ["de", "en"].into_iter().filter_map(load).collect()
}

/// In the app bundle, or in the repository for development builds.
fn dictionary_folder() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let bundled = program.parent()?.parent()?.join("Resources/dictionaries");
    if bundled.is_dir() {
        return Some(bundled);
    }
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../../resources/dictionaries");
    cfg!(debug_assertions).then(|| PathBuf::from(source))
}

impl SpellChecker for DictionaryChecker {
    fn check_word(&self, word: &str) -> bool {
        // Without dictionaries nothing is wrong.
        self.dictionaries.is_empty() || self.dictionaries.iter().any(|d| d.check(word))
    }

    fn suggest(&self, word: &str) -> Vec<String> {
        let mut candidates = Vec::new();
        for dictionary in self.dictionaries.iter() {
            let mut found = Vec::new();
            dictionary.suggest(word, &mut found);
            candidates.append(&mut found);
        }
        rank_suggestions(word, candidates)
    }
}

/// Sorts corrections from both languages by how close they are to the typo.
/// Swapped letters count as one mistake. On a tie the same case of the first
/// letter wins, then the order of the dictionary.
fn rank_suggestions(word: &str, candidates: Vec<String>) -> Vec<String> {
    let upper = |text: &str| text.chars().next().is_some_and(char::is_uppercase);
    let mut seen = HashSet::new();
    let mut scored: Vec<(usize, bool, String)> = candidates
        .into_iter()
        .filter(|candidate| candidate != word && seen.insert(candidate.clone()))
        .map(|candidate| {
            let other_case = upper(&candidate) != upper(word);
            (edit_distance(word, &candidate), other_case, candidate)
        })
        .collect();
    scored.sort_by_key(|(distance, other_case, _)| (*distance, *other_case));
    scored
        .into_iter()
        .map(|(_, _, text)| text)
        .take(5)
        .collect()
}

/// Damerau-Levenshtein distance that ignores case.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut before = vec![0; b.len() + 1];
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            row[j] = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + change);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

/// What is known about words. All editors share one until the app quits.
#[derive(Default)]
pub struct SpellSession {
    state: Mutex<SessionState>,
}

#[derive(Default)]
struct SessionState {
    verdicts: HashMap<String, bool>,
    ignored: HashSet<String>,
}

impl SpellSession {
    pub fn shared() -> Arc<Self> {
        static SHARED: LazyLock<Arc<SpellSession>> = LazyLock::new(Arc::default);
        SHARED.clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        // The state is only a cache, so it stays usable after a panic.
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn ignore_word(&self, word: &str) {
        self.state().ignored.insert(word.to_owned());
    }

    /// Checks the text and returns the misspelled words. German endings like
    /// the one in `geht's` are cut before the lookup; the reported range still
    /// covers the whole word.
    pub fn find_misspellings(&self, text: &str, checker: &dyn SpellChecker) -> Vec<SpellMark> {
        let mut tokens = tokenize_words(text);
        for token in &tokens {
            if self.state().verdicts.contains_key(&token.word) {
                continue;
            }
            let correct = checker.check_word(&token.word)
                || checker.check_word(strip_german_clitic(&token.word));
            self.state().verdicts.insert(token.word.clone(), correct);
        }
        let state = self.state();
        tokens.retain(|token| {
            state.verdicts.get(&token.word) == Some(&false) && !state.ignored.contains(&token.word)
        });
        tokens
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
        let session = SpellSession::default();
        let text = "Geht's das Haus qxz";
        let marks = session.find_misspellings(text, &checker);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].word, "qxz");
        assert_eq!(char_slice(text, marks[0].start, marks[0].end), "qxz");
        // "Geht's" was checked as "geht" and accepted.
        assert!(!marks.iter().any(|m| m.word == "Geht's"));
    }

    #[test]
    fn ignored_words_are_not_marked() {
        let checker = TestChecker::new(&["haus"]);
        let session = SpellSession::default();
        assert_eq!(session.find_misspellings("qxz", &checker).len(), 1);
        session.ignore_word("qxz");
        assert!(session.find_misspellings("qxz", &checker).is_empty());
    }

    #[test]
    fn the_dictionaries_know_german_and_english() {
        let checker = DictionaryChecker::shared();
        for word in [
            "Terminvorschlag",
            "Rechtschreibprüfung",
            "meeting",
            "don't",
            "schöne",
        ] {
            assert!(checker.check_word(word), "{word}");
        }
        assert!(!checker.check_word("Terminvorschalg"));
        assert_eq!(checker.suggest("Terminvorschalg")[0], "Terminvorschlag");
        assert_eq!(checker.suggest("occured")[0], "occurred");
        let marks = SpellSession::default().find_misspellings("Geht's dir guht?", &*checker);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].word, "guht");
    }

    #[test]
    fn swapped_letters_are_one_mistake() {
        assert_eq!(edit_distance("vorschalg", "Vorschlag"), 1);
        assert_eq!(edit_distance("", "ab"), 2);
        assert_eq!(edit_distance("haus", "maus"), 1);
        let ranked = rank_suggestions("Hsus", vec!["hub".into(), "haus".into(), "Haus".into()]);
        assert_eq!(ranked[..2], ["Haus", "haus"]);
    }
}
