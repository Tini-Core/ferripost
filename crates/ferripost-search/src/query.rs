//! Query text folding, tokenization and FTS5 match-expression construction.
//!
//! Folding contract with migration 021 (`messages_fts`, trigram tokenizer
//! `case_sensitive 0 remove_diacritics 1`):
//!
//! * The tokenizer folds case and diacritics itself, symmetrically on the
//!   indexed text and on the MATCH query, so Rust must never fold *more*
//!   than the tokenizer or query and document text diverge. [`FOLD_TABLE`]
//!   contains only characters verified to be folded by the tokenizer (see
//!   the `probe` test module); distinct letters without a canonical
//!   decomposition (ł, ø, æ, đ, ħ, ı, ð, þ) are deliberately absent and
//!   pass through unchanged, which is always safe because the tokenizer
//!   folds query and document symmetrically.
//! * ß is not a diacritic and is *not* folded by the tokenizer. Migration
//!   021 folds it at index time (`replace(..., 'ß', 'ss')`), so queries must
//!   fold it identically here.

/// One shared fold table for query-side normalization, mirrored by the probe
/// test against the real trigram tokenizer. Input is lowercased first (which
/// maps capital `ẞ` to `ß`), then each listed char is replaced by its folded
/// form. Single-character replacements are diacritic folds the tokenizer
/// performs itself (`remove_diacritics 1`, verified in `probe`); `ß`→`ss` is
/// folded at index time (migration 021), so
/// queries must fold it identically. Capital `ẞ` is listed for probe
/// coverage: lowercasing maps it to `ß` before the table lookup.
pub(crate) const FOLD_TABLE: &[(char, &str)] = &[
    ('à', "a"),
    ('á', "a"),
    ('â', "a"),
    ('ã', "a"),
    ('ä', "a"),
    ('å', "a"),
    ('ā', "a"),
    ('ă', "a"),
    ('ą', "a"),
    ('ç', "c"),
    ('ć', "c"),
    ('ĉ', "c"),
    ('ċ', "c"),
    ('č', "c"),
    ('ď', "d"),
    ('è', "e"),
    ('é', "e"),
    ('ê', "e"),
    ('ë', "e"),
    ('ē', "e"),
    ('ĕ', "e"),
    ('ė', "e"),
    ('ę', "e"),
    ('ě', "e"),
    ('ĝ', "g"),
    ('ğ', "g"),
    ('ġ', "g"),
    ('ģ', "g"),
    ('ĥ', "h"),
    ('ì', "i"),
    ('í', "i"),
    ('î', "i"),
    ('ï', "i"),
    ('ĩ', "i"),
    ('ī', "i"),
    ('ĭ', "i"),
    ('į', "i"),
    ('ĵ', "j"),
    ('ķ', "k"),
    ('ĺ', "l"),
    ('ļ', "l"),
    ('ľ', "l"),
    ('ñ', "n"),
    ('ń', "n"),
    ('ņ', "n"),
    ('ň', "n"),
    ('ò', "o"),
    ('ó', "o"),
    ('ô', "o"),
    ('õ', "o"),
    ('ö', "o"),
    ('ō', "o"),
    ('ŏ', "o"),
    ('ő', "o"),
    ('ŕ', "r"),
    ('ŗ', "r"),
    ('ř', "r"),
    ('ś', "s"),
    ('ŝ', "s"),
    ('ş', "s"),
    ('š', "s"),
    ('ſ', "s"),
    ('ţ', "t"),
    ('ť', "t"),
    ('ù', "u"),
    ('ú', "u"),
    ('û', "u"),
    ('ü', "u"),
    ('ũ', "u"),
    ('ū', "u"),
    ('ŭ', "u"),
    ('ů', "u"),
    ('ű', "u"),
    ('ų', "u"),
    ('ŵ', "w"),
    ('ý', "y"),
    ('ÿ', "y"),
    ('ŷ', "y"),
    ('ź', "z"),
    ('ż', "z"),
    ('ž', "z"),
    ('ß', "ss"),
    ('ẞ', "ss"),
];

/// Lowercase + ß→ss + diacritic stripping matching the migration-021 trigram
/// tokenizer. Used for FTS query terms, fuzzy-sender token normalization and
/// short-term LIKE patterns.
pub fn fold_for_search(text: &str) -> String {
    let lowered: String = text.chars().flat_map(char::to_lowercase).collect();
    let mut folded = String::with_capacity(lowered.len());
    let mut previous_was_ascii_letter = false;
    for ch in lowered.chars() {
        if let Some((_, replacement)) = FOLD_TABLE.iter().find(|(from, _)| *from == ch) {
            folded.push_str(replacement);
            previous_was_ascii_letter = false;
        } else if ('\u{0300}'..='\u{036f}').contains(&ch) && previous_was_ascii_letter {
            // Combining marks left over from decomposed (NFD) input or from
            // lowercasing (İ → i + combining dot) are dropped after a Latin
            // base letter, mirroring the tokenizer's diacritic removal.
        } else {
            previous_was_ascii_letter = ch.is_ascii_alphabetic();
            folded.push(ch);
        }
    }
    folded
}

/// Natural-language stop words from the query parser (German and
/// English question words). They carry no search meaning on their own.
const STOP_WORDS: &[&str] = &[
    "aber", "als", "auch", "auf", "aus", "bei", "bin", "bis", "das", "dass", "der", "die",
    "dieser", "diese", "dieses", "eine", "einer", "einem", "einen", "email", "mail", "für", "hat",
    "habe", "haben", "ich", "im", "in", "ist", "mir", "mit", "meine", "meiner", "mich", "nach",
    "oder", "sie", "sind", "und", "von", "wann", "war", "was", "wegen", "welche", "welcher",
    "welchem", "welchen", "wer", "wie", "wo", "wurde", "wurden", "zum", "zur", "a", "an", "and",
    "are", "did", "do", "for", "from", "how", "i", "is", "me", "my", "of", "on", "the", "to",
    "what", "when", "where", "which", "who", "with",
];

/// Maximum number of terms any channel evaluates per query.
const MAX_TERMS: usize = 16;

/// Maximum characters per query token: a pasted 100k-character string must
/// never build a massive trigram query.
const MAX_TOKEN_CHARS: usize = 64;

/// Maximum number of short terms folded into the single LIKE fallback query.
const MAX_SHORT_TERMS: usize = 4;

/// Push one raw token, capped at [`MAX_TOKEN_CHARS`] characters; runs shorter
/// than two characters never become tokens.
fn push_token(tokens: &mut Vec<String>, token: String) {
    if token.chars().count() >= 2 {
        tokens.push(token.chars().take(MAX_TOKEN_CHARS).collect());
    }
}

/// Raw alphanumeric runs of at least two characters, lowercased.
fn raw_query_tokens(query: &str) -> Vec<String> {
    let lowered: String = query.chars().flat_map(char::to_lowercase).collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in lowered.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            push_token(&mut tokens, std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        push_token(&mut tokens, current);
    }
    tokens
}

/// Meaningful terms for the local search paths: stop words removed (unless
/// that would leave nothing), deduplicated, capped at [`MAX_TERMS`].
pub fn query_terms(query: &str) -> Vec<String> {
    let raw = raw_query_tokens(query);
    let meaningful: Vec<&String> = raw
        .iter()
        .filter(|token| !STOP_WORDS.contains(&token.as_str()))
        .collect();
    let source: Vec<&String> = if meaningful.is_empty() {
        raw.iter().collect()
    } else {
        meaningful
    };
    let mut seen = std::collections::HashSet::new();
    let mut terms = Vec::new();
    for token in source {
        if terms.len() >= MAX_TERMS {
            break;
        }
        if seen.insert(token.clone()) {
            terms.push(token.clone());
        }
    }
    terms
}

/// FTS5 trigram-eligible terms: folded and at least three characters long.
/// Shorter terms cannot hit the trigram index and go to [`short_terms`].
pub fn fts_terms(query: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    query_terms(query)
        .iter()
        .map(|term| fold_for_search(term))
        .filter(|term| term.chars().count() >= 3)
        .filter(|term| seen.insert(term.clone()))
        .collect()
}

/// Terms too short for the trigram index (fewer than three folded
/// characters), capped at [`MAX_SHORT_TERMS`]. They are matched with one
/// bound-parameter `LIKE` fallback query instead of MATCH, so they can never
/// break FTS5 syntax. Folded terms are alphanumeric only, so they cannot
/// contain `LIKE` wildcards either.
pub fn short_terms(query: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    query_terms(query)
        .iter()
        .map(|term| fold_for_search(term))
        .filter(|term| (1..3).contains(&term.chars().count()))
        .filter(|term| seen.insert(term.clone()))
        .take(MAX_SHORT_TERMS)
        .collect()
}

/// Quote one term for an FTS5 MATCH expression: wrapped in double quotes with
/// embedded quotes doubled. Quoted terms are literal phrases, so arbitrary
/// user input (quotes, AND/OR/NOT, `*`, `^`, unbalanced parens) can never
/// cause an FTS5 syntax error.
pub fn quote_fts5(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

/// A complete, safe MATCH expression: every trigram-eligible term quoted and
/// OR-joined. Empty when the query has no eligible term.
pub fn build_fts_match(query: &str) -> String {
    fts_terms(query)
        .iter()
        .map(|term| quote_fts5(term))
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_sharp_s_and_diacritics() {
        assert_eq!(fold_for_search("Straße"), "strasse");
        assert_eq!(fold_for_search("STRASSE"), "strasse");
        assert_eq!(fold_for_search("Müller"), "muller");
        assert_eq!(fold_for_search("Großflächentafeln"), "grossflachentafeln");
        assert_eq!(fold_for_search("café"), "cafe");
        // Capital sharp S folds like lowercase ß (lowercasing maps ẞ→ß first).
        assert_eq!(fold_for_search("ẞ"), "ss");
        assert_eq!(fold_for_search("GROSSEẞ"), "grossess");
        // Distinct letters without canonical decomposition stay untouched.
        assert_eq!(fold_for_search("łódź"), "łodz");
        assert_eq!(fold_for_search("Æon"), "æon");
    }

    #[test]
    fn folds_decomposed_input() {
        // NFD form of "Müller" (u + combining diaeresis).
        assert_eq!(fold_for_search("Mu\u{0308}ller"), "muller");
    }

    #[test]
    fn tokenizes_and_filters_stop_words() {
        assert_eq!(
            query_terms("Was ist der Wintergarten?"),
            vec!["wintergarten"]
        );
        assert_eq!(query_terms("mail von mueller"), vec!["mueller"]);
        // All-stop-word queries fall back to the raw tokens.
        assert_eq!(query_terms("und oder"), vec!["und", "oder"]);
        // Single characters never become tokens.
        assert!(query_terms("a b c").is_empty());
    }

    #[test]
    fn caps_token_length_and_short_term_count() {
        // A pasted 100k-character string collapses to one 64-char token.
        let terms = query_terms(&"a".repeat(100_000));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].chars().count(), 64);
        // At most four short terms feed the single LIKE fallback query.
        assert_eq!(short_terms("ab cd ef gh ij kl").len(), 4);
        assert_eq!(short_terms("garten al straße"), vec!["al"]);
    }

    #[test]
    fn splits_terms_by_trigram_eligibility() {
        assert_eq!(fts_terms("garten al straße"), vec!["garten", "strasse"]);
        assert_eq!(short_terms("garten al straße"), vec!["al"]);
        assert!(fts_terms("a an").is_empty());
    }

    #[test]
    fn quoting_neutralizes_fts5_syntax() {
        assert_eq!(quote_fts5("garten"), "\"garten\"");
        assert_eq!(quote_fts5("a\"b"), "\"a\"\"b\"");
        for hostile in [
            "\"",
            "\"\"\"",
            "AND",
            "OR",
            "NOT",
            "*",
            "^",
            "(",
            ")",
            "(((",
            "NEAR(",
            "garten OR mueller",
            "a\" OR \"b",
            "*^*",
            "column:filter",
            "{}",
        ] {
            let expression = build_fts_match(hostile);
            // Every term in the expression is quoted; no bare syntax leaks.
            if !expression.is_empty() {
                assert!(expression.starts_with('"'), "hostile: {hostile:?}");
                assert!(expression.ends_with('"'), "hostile: {hostile:?}");
            }
        }
    }
}
