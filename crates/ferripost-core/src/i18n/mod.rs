//! Bilingual (DE/EN) strings and formatting helpers.
//!
//! The build generates [`StringKey`] directly from the tables in
//! [`domains`] (one `(key, en, de)` table per source domain). Lookup is a
//! binary search per domain table; every variant appears in exactly one
//! table, which the tests in this module verify for all keys.

mod domains;
mod format;
include!(concat!(env!("OUT_DIR"), "/string_keys.rs"));

pub use format::{
    DueLabel, DueWhen, due_label, format_full_date, format_long_date, format_masthead_date,
    format_message_time, format_row_time, format_short_day, weekday_name,
};

use crate::Language;

/// The string for `key` in `lang`. Every [`StringKey`] variant is present in
/// the tables (tested), so the fallback is unreachable.
pub fn t(lang: Language, key: StringKey) -> &'static str {
    for domain in DOMAINS {
        if let Ok(i) = domain.binary_search_by_key(&key, |(k, _, _)| *k) {
            let (_, en, de) = domain[i];
            return match lang {
                Language::De => de,
                Language::En => en,
            };
        }
    }
    unreachable!("every StringKey variant is in exactly one domain table")
}

/// Translates `key` and replaces every `{name}` placeholder with its value,
/// like the renderer's `t(key, vars)`.
pub fn fmt(lang: Language, key: StringKey, vars: &[(&str, &str)]) -> String {
    let mut s = t(lang, key).to_owned();
    for (name, value) in vars {
        s = s.replace(&format!("{{{name}}}"), value);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_keys_round_trip_non_empty_in_both_languages() {
        let total: usize = DOMAINS.iter().map(|d| d.len()).sum();
        assert_eq!(total, StringKey::COUNT, "table entries vs declared count");
        for domain in DOMAINS {
            for (key, en, de) in domain.iter() {
                assert!(!en.is_empty(), "empty EN string for {key:?}");
                assert!(!de.is_empty(), "empty DE string for {key:?}");
                assert_eq!(t(Language::En, *key), *en, "EN round trip for {key:?}");
                assert_eq!(t(Language::De, *key), *de, "DE round trip for {key:?}");
            }
        }
    }

    #[test]
    fn domain_tables_are_sorted_and_disjoint() {
        for domain in DOMAINS {
            assert!(domain.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
        }
        for (i, a) in DOMAINS.iter().enumerate() {
            for b in &DOMAINS[i + 1..] {
                assert!(
                    a.iter()
                        .all(|(k, _, _)| b.binary_search_by_key(k, |(x, _, _)| *x).is_err())
                );
            }
        }
    }

    #[test]
    fn spot_checks_bilingual_strings() {
        assert_eq!(t(Language::En, StringKey::Cancel), "Cancel");
        assert_eq!(t(Language::De, StringKey::Cancel), "Abbrechen");
        assert_eq!(t(Language::En, StringKey::NoSubject), "(No subject)");
        assert_eq!(t(Language::De, StringKey::NoSubject), "(Kein Betreff)");
        assert_eq!(
            t(Language::De, StringKey::AppLockWait),
            "Zu viele falsche Passwörter. Neuer Versuch in {n} s."
        );
        assert_eq!(
            t(Language::En, StringKey::ToastSendFailed),
            "Send failed — your draft is safe."
        );
    }

    #[test]
    fn fmt_replaces_all_placeholders() {
        assert_eq!(
            fmt(Language::En, StringKey::AppLockWait, &[("n", "30")]),
            "Too many wrong passwords. Try again in 30 s."
        );
        assert_eq!(
            fmt(Language::De, StringKey::AppLockWait, &[("n", "30")]),
            "Zu viele falsche Passwörter. Neuer Versuch in 30 s."
        );
        // Unknown variables and missing values leave the text untouched.
        assert_eq!(
            fmt(Language::En, StringKey::AppLockWait, &[("x", "1")]),
            "Too many wrong passwords. Try again in {n} s."
        );
    }
}
