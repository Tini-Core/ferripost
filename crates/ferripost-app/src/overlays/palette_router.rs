//! Route palette queries to commands, search or Ferris.

use std::borrow::Cow;

use icu_normalizer::DecomposingNormalizerBorrowed;

use crate::chrome::command_bar::Mbox;

/// One command of the palette (`PaletteCommandDescriptor` + the renderer's
/// `Cmd`).
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteCommand {
    pub id: String,
    pub label: String,
    pub note: String,
    /// Key badge — `None` when there is no shortcut.
    pub key: Option<String>,
}

/// The mailbox of a search hit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailboxKind {
    Inbox,
    Sent,
    Archive,
    Other,
}

/// `searchable`: NFKD, strip the combining marks U+0300–U+036F, lowercase,
/// replace every run of non-letters/numbers with one space, trim.
pub fn searchable(value: &str) -> String {
    let nfkd = DecomposingNormalizerBorrowed::new_nfkd();
    let decomposed: Cow<str> = nfkd.normalize(value);
    let mut out = String::with_capacity(decomposed.len());
    let mut last_was_space = true; // trims leading space
    for c in decomposed.chars() {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        for lower in c.to_lowercase() {
            if lower.is_alphanumeric() {
                out.push(lower);
                last_was_space = false;
            } else if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        }
    }
    out.trim_end().to_owned()
}

/// `commandScore`: exact label 1000, prefix 700, word boundary 600, haystack
/// 500, all tokens 300, else 0.
fn command_score(command: &PaletteCommand, query: &str) -> u32 {
    let label = searchable(&command.label);
    let note = searchable(&command.note);
    let haystack = format!("{label} {note}").trim().to_owned();

    if label == query {
        return 1000;
    }
    if label.starts_with(query) {
        return 700;
    }
    if label.contains(&format!(" {query}")) {
        return 600;
    }
    if haystack.contains(query) {
        return 500;
    }
    let tokens: Vec<&str> = query.split(' ').filter(|token| !token.is_empty()).collect();
    if !tokens.is_empty() && tokens.iter().all(|token| haystack.contains(token)) {
        return 300;
    }
    0
}

/// The result of routing one query (`PaletteQueryRoute`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaletteQueryRoute {
    pub command_query: String,
    pub command_ids: Vec<String>,
    pub forced_commands: bool,
}

/// `routePaletteQuery`: filters the command palette without UI state. A
/// leading `>` is kept as a deliberate commands-only mode.
pub fn route_palette_query(raw_query: &str, commands: &[PaletteCommand]) -> PaletteQueryRoute {
    let trimmed = raw_query.trim();
    let forced_commands = trimmed.starts_with('>');
    let command_query = if forced_commands {
        trimmed[1..].trim()
    } else {
        trimmed
    }
    .to_owned();
    let normalized_query = searchable(&command_query);

    if normalized_query.is_empty() {
        return PaletteQueryRoute {
            command_query,
            command_ids: commands.iter().map(|c| c.id.clone()).collect(),
            forced_commands,
        };
    }

    let mut scored: Vec<(usize, u32, &PaletteCommand)> = commands
        .iter()
        .enumerate()
        .map(|(position, command)| (position, command_score(command, &normalized_query), command))
        .filter(|(_, score, _)| *score > 0)
        .collect();
    // Score descending, then original position ascending.
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    PaletteQueryRoute {
        command_query,
        command_ids: scored.into_iter().map(|(_, _, c)| c.id.clone()).collect(),
        forced_commands,
    }
}

/// The palette selection (`PaletteSelection`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaletteSelection {
    pub id: Option<String>,
    pub manual: bool,
}

/// `reconcilePaletteSelection`: automatic selection follows the first result;
/// once the user has navigated, their selection stays stable across updates.
pub fn reconcile_palette_selection(
    current: &PaletteSelection,
    entry_ids: &[String],
) -> PaletteSelection {
    let first_id = entry_ids.first().cloned();
    let still_visible = current
        .id
        .as_ref()
        .is_some_and(|id| entry_ids.iter().any(|entry| entry == id));
    let next_id = if current.manual && still_visible {
        current.id.clone()
    } else {
        first_id
    };
    if next_id == current.id {
        current.clone()
    } else {
        PaletteSelection {
            id: next_id,
            manual: false,
        }
    }
}

/// Only real visible mailboxes are switched to on open
/// (`visibleMailboxForSearchHit`).
pub fn visible_mailbox_for_search_hit(mailbox: MailboxKind) -> Option<Mbox> {
    match mailbox {
        MailboxKind::Inbox => Some(Mbox::Inbox),
        MailboxKind::Sent => Some(Mbox::Sent),
        MailboxKind::Archive | MailboxKind::Other => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: &str, label: &str, note: &str) -> PaletteCommand {
        PaletteCommand {
            id: id.to_owned(),
            label: label.to_owned(),
            note: note.to_owned(),
            key: None,
        }
    }

    fn commands() -> Vec<PaletteCommand> {
        vec![
            command("compose", "New email", ""),
            command("go-inbox", "Go to inbox", ""),
            command("settings", "Open settings", "Accounts, ferris, help"),
            command("shortcuts", "Keyboard shortcuts", ""),
        ]
    }

    #[test]
    fn searchable_normalizes_like_the_renderer() {
        assert_eq!(searchable("Café"), "cafe");
        assert_eq!(searchable("  Hello   World! "), "hello world");
        assert_eq!(searchable("Über"), "uber");
        assert_eq!(searchable("a\u{0301}b"), "ab");
        assert_eq!(searchable(""), "");
    }

    #[test]
    fn empty_query_lists_all_commands_in_order() {
        let route = route_palette_query("", &commands());
        assert!(!route.forced_commands);
        assert_eq!(
            route.command_ids,
            vec!["compose", "go-inbox", "settings", "shortcuts"]
        );
    }

    #[test]
    fn leading_greater_than_forces_command_only_mode() {
        let route = route_palette_query(">set", &commands());
        assert!(route.forced_commands);
        assert_eq!(route.command_query, "set");
        assert_eq!(route.command_ids, vec!["settings"]);
        // Without the >, the same query still routes to commands here (the
        // mail search lives in Ferris view), but the mode flag differs.
        let route = route_palette_query("set", &commands());
        assert!(!route.forced_commands);
        assert_eq!(route.command_ids, vec!["settings"]);
    }

    #[test]
    fn scoring_prefers_exact_then_prefix_then_word_then_haystack() {
        let cmds = vec![
            command("a", "Settings", ""),
            command("b", "Open settings", ""),
            command("c", "Mail settings export", ""),
            command("d", "Unrelated", "settings note"),
        ];
        let route = route_palette_query("settings", &cmds);
        assert_eq!(route.command_ids[0], "a", "exact label wins");
        assert_eq!(route.command_ids[1], "b", "prefix wins next");
        assert!(
            route.command_ids.contains(&"c".to_owned()),
            "word boundary matches"
        );
        assert!(
            route.command_ids.contains(&"d".to_owned()),
            "haystack matches"
        );
    }

    #[test]
    fn no_match_yields_no_commands() {
        let route = route_palette_query("zzz", &commands());
        assert!(route.command_ids.is_empty());
    }

    #[test]
    fn selection_reconciles_to_first_unless_manual_and_visible() {
        let ids = vec!["a".to_owned(), "b".to_owned()];
        // Automatic selection follows the first entry.
        let selection = reconcile_palette_selection(
            &PaletteSelection {
                id: None,
                manual: false,
            },
            &ids,
        );
        assert_eq!(selection.id.as_deref(), Some("a"));
        assert!(!selection.manual);
        // A manual selection that stays visible is kept.
        let selection = reconcile_palette_selection(
            &PaletteSelection {
                id: Some("b".to_owned()),
                manual: true,
            },
            &ids,
        );
        assert_eq!(selection.id.as_deref(), Some("b"));
        assert!(selection.manual);
        // A manual selection that scrolled away falls back to the first.
        let selection = reconcile_palette_selection(
            &PaletteSelection {
                id: Some("b".to_owned()),
                manual: true,
            },
            &["c".to_owned()],
        );
        assert_eq!(selection.id.as_deref(), Some("c"));
        assert!(!selection.manual);
    }

    #[test]
    fn only_visible_mailboxes_are_switched_to() {
        assert_eq!(
            visible_mailbox_for_search_hit(MailboxKind::Inbox),
            Some(Mbox::Inbox)
        );
        assert_eq!(
            visible_mailbox_for_search_hit(MailboxKind::Sent),
            Some(Mbox::Sent)
        );
        assert_eq!(visible_mailbox_for_search_hit(MailboxKind::Archive), None);
        assert_eq!(visible_mailbox_for_search_hit(MailboxKind::Other), None);
    }
}
