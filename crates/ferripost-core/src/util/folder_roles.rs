//! IMAP folder role detection.

use std::collections::HashSet;

/// IMAP folder role; drives sync mode, folder tree and spam exclusion.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Archive,
    Junk,
    Trash,
    Other,
}

impl FolderRole {
    /// The SPECIAL-USE flag this role maps to, if any (`\Inbox` is implied by
    /// the folder name and never inferred from one).
    pub fn special_use(self) -> Option<&'static str> {
        match self {
            Self::Sent => Some("\\Sent"),
            Self::Drafts => Some("\\Drafts"),
            Self::Archive => Some("\\Archive"),
            Self::Junk => Some("\\Junk"),
            Self::Trash => Some("\\Trash"),
            Self::Inbox | Self::Other => None,
        }
    }
}

/// Role reported by the server's SPECIAL-USE flag; unknown flags are `Other`.
pub fn folder_role(special_use: Option<&str>) -> FolderRole {
    match special_use {
        Some("\\Inbox") => FolderRole::Inbox,
        Some("\\Sent") => FolderRole::Sent,
        Some("\\Drafts") => FolderRole::Drafts,
        Some("\\Archive") => FolderRole::Archive,
        Some("\\Junk") => FolderRole::Junk,
        Some("\\Trash") => FolderRole::Trash,
        _ => FolderRole::Other,
    }
}

/// Last path segment — a folder's display name.
pub fn folder_leaf<'a>(path: &'a str, delimiter: Option<&str>) -> &'a str {
    let Some(delimiter) = delimiter else {
        return path;
    };
    let leaf = path.rsplit(delimiter).next().unwrap_or(path);
    if leaf.is_empty() { path } else { leaf }
}

/// Known folder names (lowercase, last path segment) per role.
static ROLE_NAMES: &[(FolderRole, &[&str])] = &[
    (
        FolderRole::Junk,
        &[
            "junk",
            "spam",
            "junk mail",
            "junk e-mail",
            "junk email",
            "junk-e-mail",
            "bulk mail",
            "spam-verdacht",
            "spamverdacht",
            "unerwünscht",
            "courrier indésirable",
            "correo no deseado",
        ],
    ),
    (
        FolderRole::Trash,
        &[
            "trash",
            "bin",
            "deleted",
            "deleted items",
            "deleted messages",
            "papierkorb",
            "gelöschte elemente",
            "gelöschte objekte",
            "gelöscht",
        ],
    ),
    (
        FolderRole::Sent,
        &[
            "sent",
            "sent items",
            "sent mail",
            "sent messages",
            "gesendet",
            "gesendete elemente",
            "gesendete objekte",
        ],
    ),
    (
        FolderRole::Drafts,
        &["drafts", "draft", "entwürfe", "entwurf"],
    ),
    (FolderRole::Archive, &["archive", "archiv", "archives"]),
];

/// Role from the name alone; only for top-level folders or directly under
/// INBOX/[Gmail].
pub fn role_from_name(path: &str, delimiter: Option<&str>) -> FolderRole {
    let parts: Vec<&str> = match delimiter {
        Some(d) => path.split(d).collect(),
        None => vec![path],
    };
    if parts.len() > 2 {
        return FolderRole::Other;
    }
    if parts.len() == 2 {
        let parent = parts[0].to_lowercase();
        if parent != "inbox" && parent != "[gmail]" && parent != "[google mail]" {
            return FolderRole::Other;
        }
    }
    let leaf = parts[parts.len() - 1].trim().to_lowercase();
    for (role, names) in ROLE_NAMES {
        if names.contains(&leaf.as_str()) {
            return *role;
        }
    }
    FolderRole::Other
}

/// One folder of an IMAP LIST response.
#[derive(Clone, Copy, Debug)]
pub struct FolderBox<'a> {
    pub path: &'a str,
    pub delimiter: Option<&'a str>,
    pub special_use: Option<&'a str>,
}

/// Fill in SPECIAL-USE for a whole LIST response. Server flags always win.
/// Junk is detected by name even if a `\Junk` folder already exists (better
/// to filter spam once too often); the other roles only if the server does
/// not report them at all — otherwise there would be two "Sent".
pub fn infer_special_uses(boxes: &[FolderBox]) -> Vec<Option<String>> {
    let flagged: HashSet<&str> = boxes.iter().filter_map(|b| b.special_use).collect();
    let mut claimed: HashSet<&'static str> = HashSet::new();
    boxes
        .iter()
        .map(|b| {
            if b.path.eq_ignore_ascii_case("INBOX") {
                return Some("\\Inbox".to_owned());
            }
            if let Some(special_use) = b.special_use {
                return Some(special_use.to_owned());
            }
            let role = role_from_name(b.path, b.delimiter);
            let special = role.special_use()?;
            if role == FolderRole::Junk {
                return Some(special.to_owned());
            }
            if flagged.contains(special) || claimed.contains(special) {
                return None;
            }
            claimed.insert(special);
            Some(special.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_roles_from_flags_and_names() {
        assert_eq!(folder_role(Some("\\Sent")), FolderRole::Sent);
        assert_eq!(folder_role(Some("\\Unknown")), FolderRole::Other);
        assert_eq!(folder_role(None), FolderRole::Other);
        assert_eq!(role_from_name("INBOX", None), FolderRole::Other);
        assert_eq!(role_from_name("Papierkorb", None), FolderRole::Trash);
        assert_eq!(role_from_name("INBOX/Sent", Some("/")), FolderRole::Sent);
        assert_eq!(role_from_name("[Gmail]/Spam", Some("/")), FolderRole::Junk);
        assert_eq!(
            role_from_name("Projects/Sent", Some("/")),
            FolderRole::Other
        );
        assert_eq!(role_from_name("a/b/c", Some("/")), FolderRole::Other);
        assert_eq!(folder_leaf("INBOX/Sent", Some("/")), "Sent");
        assert_eq!(folder_leaf("INBOX", None), "INBOX");
    }

    #[test]
    fn infer_special_uses_prefers_server_flags() {
        let boxes = [
            FolderBox {
                path: "INBOX",
                delimiter: None,
                special_use: None,
            },
            FolderBox {
                path: "Sent",
                delimiter: None,
                special_use: Some("\\Sent"),
            },
            FolderBox {
                path: "Gesendet",
                delimiter: None,
                special_use: None,
            },
            FolderBox {
                path: "Junk-E-Mail",
                delimiter: None,
                special_use: None,
            },
            FolderBox {
                path: "Archive",
                delimiter: None,
                special_use: None,
            },
        ];
        assert_eq!(
            infer_special_uses(&boxes),
            vec![
                Some("\\Inbox".to_owned()),
                Some("\\Sent".to_owned()),
                None, // \Sent already flagged by the server
                Some("\\Junk".to_owned()),
                Some("\\Archive".to_owned()),
            ]
        );
    }
}
