//! Cross-page settings search index.
//!
//! Every setting row of all seven pages is indexed — including expert rows and
//! rows whose parent toggle is off — with DE + EN keywords, so typing in the
//! sidebar search box filters live and jumps straight to the matching page and
//! row (`data-setting` id). Kept pure (no GPUI) so it is unit-testable.

use std::borrow::Cow;

use icu_normalizer::DecomposingNormalizerBorrowed;

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use super::rows::SettingsPageId;

/// One indexed setting row (`SettingEntry`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettingEntry {
    /// The row's `data-setting` id; a result scrolls to it and flashes it.
    pub id: &'static str,
    pub page: SettingsPageId,
    pub label: StringKey,
    pub desc: Option<StringKey>,
    /// Extra words people might type, in both languages (`also`).
    pub also: &'static str,
    /// Hidden until expert mode is on.
    pub expert: bool,
}

const fn entry(
    id: &'static str,
    page: SettingsPageId,
    label: StringKey,
    desc: Option<StringKey>,
    also: &'static str,
    expert: bool,
) -> SettingEntry {
    SettingEntry {
        id,
        page,
        label,
        desc,
        also,
        expert,
    }
}

use SettingsPageId::*;
use StringKey::*;

/// Every setting row across all 7 pages (`SETTINGS_INDEX`), in page order.
pub static SETTINGS_INDEX: &[SettingEntry] = &[
    // General
    entry(
        "language",
        General,
        SetLanguage,
        None,
        "sprache english deutsch",
        false,
    ),
    entry(
        "theme",
        General,
        ThemePickHead,
        None,
        "nord catppuccin letterpress",
        false,
    ),
    entry(
        "mode",
        General,
        ModeHead,
        None,
        "dark light dunkel hell",
        false,
    ),
    entry(
        "textSize",
        General,
        TextSizeHead,
        Some(TextSizeHint),
        "font",
        false,
    ),
    entry(
        "density",
        General,
        DensityHead,
        Some(DensityHint),
        "compact",
        false,
    ),
    entry(
        "paneWidths",
        General,
        SetPaneWidths,
        Some(SetPaneWidthsDesc),
        "",
        true,
    ),
    entry(
        "defaultMailApp",
        General,
        DefaultMailApp,
        Some(DefaultMailAppDesc),
        "standard mailto link email address e-mail-adresse",
        false,
    ),
    entry(
        "autoUpdate",
        General,
        SetAutoUpdate,
        Some(SetAutoUpdateDesc),
        "",
        false,
    ),
    entry(
        "version",
        General,
        SetCheckNow,
        None,
        "version update",
        false,
    ),
    entry(
        "singleKeys",
        General,
        SingleKeysLabel,
        Some(SetSingleKeysDesc),
        "",
        false,
    ),
    entry(
        "expert",
        General,
        SetExpertLabel,
        Some(SetExpertDesc),
        "",
        false,
    ),
    // Accounts
    entry(
        "accounts",
        Accounts,
        SetAddAccount,
        None,
        "imap gmail outlook konto",
        false,
    ),
    entry(
        "accountColor",
        Accounts,
        AccountColor,
        None,
        "colour",
        false,
    ),
    entry("signature", Accounts, SetSignature, None, "", false),
    entry(
        "senders",
        Accounts,
        SetSenders,
        Some(SetSendersDesc),
        "alias from von name info@ sales@",
        false,
    ),
    entry(
        "sharedMailboxes",
        Accounts,
        SetShared,
        Some(SetSharedDesc),
        "team group gruppe info@ sales@ freigegeben",
        false,
    ),
    entry(
        "away",
        Accounts,
        SetAway,
        Some(SetAwayDesc),
        "vacation holiday auto-reply autoresponder urlaub abwesend automatische antwort",
        false,
    ),
    entry(
        "style",
        Accounts,
        SetLearnStyle,
        None,
        "voice stil tone",
        false,
    ),
    entry("styleRules", Accounts, VoiceRulesLabel, None, "", false),
    entry(
        "styleRelearn",
        Accounts,
        SetStyleRelearn,
        Some(SetStyleRelearnDesc),
        "",
        true,
    ),
    entry("syncRange", Accounts, SyncRangeLabel, None, "", true),
    entry(
        "credentials",
        Accounts,
        SetSignIn,
        None,
        "password passwort",
        false,
    ),
    entry(
        "disconnect",
        Accounts,
        SetDisconnect,
        None,
        "remove delete",
        false,
    ),
    // Ferris
    entry(
        "ferrisMode",
        Ferris,
        SetFerrisWhere,
        None,
        "ai ki ollama openrouter llm",
        false,
    ),
    entry(
        "openrouterKey",
        Ferris,
        SetOrKey,
        None,
        "api key schlüssel",
        false,
    ),
    entry(
        "tasksAuto",
        Ferris,
        SetTasksAuto,
        Some(SetTasksAutoDesc),
        "",
        false,
    ),
    entry(
        "followups",
        Ferris,
        SetFollowups,
        Some(SetFollowupsDesc),
        "",
        false,
    ),
    entry("followupDays", Ferris, SetRemindAfter, None, "", false),
    entry(
        "draftCalendar",
        Ferris,
        SetDraftCalendar,
        Some(SetDraftCalendarDesc),
        "",
        false,
    ),
    entry(
        "dictation",
        Ferris,
        SetDictation,
        None,
        "voice speech sprache diktat",
        false,
    ),
    entry("providers", Ferris, SetProvidersHead, None, "", true),
    entry(
        "modelSort",
        Ferris,
        SetModelSort,
        Some(SetModelSortDesc),
        "",
        true,
    ),
    entry(
        "modelWrite",
        Ferris,
        SetModelWrite,
        Some(SetModelWriteDesc),
        "",
        true,
    ),
    entry(
        "modelDecision",
        Ferris,
        SetModelDecision,
        Some(SetModelDecisionDesc),
        "",
        true,
    ),
    entry(
        "modelDictation",
        Ferris,
        SetModelDictationHead,
        None,
        "",
        true,
    ),
    entry("zdr", Ferris, SetZdr, Some(SetZdrDesc), "", true),
    entry(
        "localThinking",
        Ferris,
        SetLocalThinking,
        Some(SetLocalThinkingDesc),
        "",
        true,
    ),
    entry("searchModel", Ferris, SetSearchModel, None, "", true),
    // Mail
    entry(
        "showFolders",
        Mail,
        ShowFoldersLabel,
        Some(SetShowFoldersDesc),
        "",
        false,
    ),
    entry(
        "autoJunk",
        Mail,
        SetAutoJunk,
        Some(SetAutoJunkDesc),
        "spam",
        false,
    ),
    entry(
        "templates",
        Mail,
        TemplatesHead,
        Some(TemplatesNote),
        "vorlage textbaustein snippet canned response standard answer platzhalter placeholder",
        false,
    ),
    entry("rules", Mail, RulesHead, None, "filter", false),
    // Calendar
    entry(
        "calendars",
        Calendar,
        SetCalendarsHead,
        None,
        "caldav carddav",
        false,
    ),
    entry("tasksSync", Calendar, TaskSyncHead, None, "", false),
    entry(
        "invitations",
        Calendar,
        IvSetHead,
        None,
        "meeting termin",
        false,
    ),
    // Privacy & security
    entry(
        "localOnly",
        Privacy,
        SetLocalOnly,
        Some(SetLocalOnlyDesc),
        "",
        false,
    ),
    entry(
        "remoteImages",
        Privacy,
        SetBlockImages,
        Some(SetBlockImagesDesc),
        "",
        false,
    ),
    entry(
        "verifiedOnly",
        Privacy,
        SetVerifiedOnly,
        Some(SetVerifiedOnlyDesc),
        "",
        false,
    ),
    entry(
        "linkTracking",
        Privacy,
        SetLinkTracking,
        Some(SetLinkTrackingDesc),
        "",
        false,
    ),
    entry(
        "hideNotify",
        Privacy,
        SetHideNotify,
        Some(SetHideNotifyDesc),
        "",
        false,
    ),
    entry(
        "pgpKeys",
        Privacy,
        SetEncryption,
        None,
        "pgp openpgp key",
        false,
    ),
    entry(
        "pgp.encryptDefault",
        Privacy,
        PgpEncryptHead,
        None,
        "",
        false,
    ),
    entry("pgp.autocrypt", Privacy, PgpAutocryptHead, None, "", true),
    entry("pgp.postQuantum", Privacy, PgpPqHead, None, "", true),
    entry("pgp.keyLookup", Privacy, PgpLookupHead, None, "", true),
    entry("pgp.aiPolicy", Privacy, PgpAiHead, None, "", true),
    entry("smime.sign", Privacy, SmimeSignHead, None, "", true),
    entry(
        "smime",
        Privacy,
        SetSmime,
        None,
        "certificate zertifikat",
        true,
    ),
    entry(
        "appLock",
        Privacy,
        AppLockTogglePassword,
        None,
        "touch id",
        false,
    ),
    entry("appLockAfter", Privacy, AppLockAfter, None, "", false),
    entry("connections", Privacy, SetConnectionsHead, None, "", true),
    // Help
    entry(
        "shortcuts",
        Help,
        SetShortcuts,
        None,
        "keyboard tastatur",
        false,
    ),
    entry(
        "report",
        Help,
        ReportTitle,
        None,
        "bug error fehler log",
        false,
    ),
    entry("diagnostics", Help, DiagTitle, None, "performance", true),
];

/// Lower case without accents, so "Uber" finds "Über" (`fold`).
pub fn fold(s: &str) -> String {
    let nfd = DecomposingNormalizerBorrowed::new_nfd();
    let decomposed: Cow<str> = nfd.normalize(s);
    let mut out = String::with_capacity(decomposed.len());
    for c in decomposed.chars() {
        // Strip the combining diacritical marks U+0300–U+036F.
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        for lower in c.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

/// Settings whose label, description or extra words contain every word of the
/// query. Label matches come first (`searchSettings`).
pub fn search_settings(query: &str, lang: Language) -> Vec<&'static SettingEntry> {
    let folded = fold(query);
    let words: Vec<&str> = folded
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(&'static SettingEntry, u8)> = Vec::new();
    for entry in SETTINGS_INDEX {
        let label = fold(t(lang, entry.label));
        let mut text = label.clone();
        if let Some(desc) = entry.desc {
            text.push(' ');
            text.push_str(&fold(t(lang, desc)));
        }
        if !entry.also.is_empty() {
            text.push(' ');
            text.push_str(&fold(entry.also));
        }
        if !words.iter().all(|w| text.contains(w)) {
            continue;
        }
        let score = if words.iter().all(|w| label.contains(w)) {
            0
        } else {
            1
        };
        scored.push((entry, score));
    }
    scored.sort_by_key(|(_, score)| *score);
    scored.into_iter().map(|(entry, _)| entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_strips_accents_and_lowercases() {
        assert_eq!(fold("Über"), "uber");
        assert_eq!(fold("Schlüssel"), "schlussel");
        assert_eq!(fold("DEUTSCH"), "deutsch");
        // fold does not trim; the query tokenizer handles whitespace.
        assert_eq!(fold("  «Gesendet»  "), "  «gesendet»  ");
    }

    #[test]
    fn empty_query_returns_nothing() {
        assert!(search_settings("", Language::En).is_empty());
        assert!(search_settings("   ", Language::De).is_empty());
    }

    #[test]
    fn finds_settings_across_all_seven_pages_in_en() {
        for (query, page) in [
            ("language", General),
            ("disconnect", Accounts),
            ("openrouter", Ferris),
            ("folders", Mail),
            ("caldav", Calendar),
            ("lock", Privacy),
            ("shortcut", Help),
        ] {
            let results = search_settings(query, Language::En);
            assert!(
                results.iter().any(|e| e.page == page),
                "EN query {query:?} must find a row on {page:?}"
            );
        }
    }

    #[test]
    fn finds_settings_across_all_seven_pages_in_de() {
        for (query, page) in [
            ("sprache", General),
            ("trennen", Accounts),
            ("diktat", Ferris),
            ("spam", Mail),
            ("termin", Calendar),
            ("zertifikat", Privacy),
            ("tastatur", Help),
        ] {
            let results = search_settings(query, Language::De);
            assert!(
                results.iter().any(|e| e.page == page),
                "DE query {query:?} must find a row on {page:?}"
            );
        }
    }

    #[test]
    fn finds_expert_settings() {
        // Expert-only rows are indexed even while expert mode is off.
        let results = search_settings("column", Language::En);
        assert!(results.iter().any(|e| e.id == "paneWidths" && e.expert));
        let results = search_settings("zero", Language::En);
        assert!(results.iter().any(|e| e.id == "zdr" && e.expert));
        let results = search_settings("diagnostics", Language::En);
        assert!(results.iter().any(|e| e.id == "diagnostics" && e.expert));
        let results = search_settings("quantum", Language::En);
        assert!(
            results.iter().any(|e| e.id == "pgp.postQuantum"),
            "'quantum' must find the post-quantum row"
        );
    }

    #[test]
    fn label_matches_rank_first() {
        let results = search_settings("theme", Language::En);
        assert!(!results.is_empty());
        // The row whose label is exactly "Theme" ranks before rows that only
        // mention the word in their description.
        let first = results[0];
        assert_eq!(first.id, "theme");
    }

    #[test]
    fn multi_word_query_requires_all_words() {
        assert!(
            search_settings("api key", Language::En)
                .iter()
                .any(|e| e.id == "openrouterKey")
        );
        assert!(search_settings("api nonexistent", Language::En).is_empty());
    }

    #[test]
    fn every_page_has_indexed_rows() {
        for page in SettingsPageId::ALL {
            assert!(
                SETTINGS_INDEX.iter().any(|e| e.page == page),
                "page {page:?} has no indexed rows"
            );
        }
    }

    #[test]
    fn search_clears_cleanly() {
        // A query that matched, then cleared, returns to the full page view.
        assert!(!search_settings("theme", Language::En).is_empty());
        assert!(search_settings("", Language::En).is_empty());
        assert!(search_settings(" ", Language::En).is_empty());
    }
}
