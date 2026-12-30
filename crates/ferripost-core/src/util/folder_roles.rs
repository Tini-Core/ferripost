//! IMAP folder role detection.

use std::borrow::Cow;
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

/// The path of a folder as people read it. IMAP writes letters outside ASCII
/// in a UTF-7 of its own (RFC 3501, 5.1.3): `Entw&APw-rfe`. A path that does not
/// follow the rules stays as it is.
pub fn folder_text(path: &str) -> Cow<'_, str> {
    if !path.contains('&') {
        return Cow::Borrowed(path);
    }
    decode_folder_path(path).map_or(Cow::Borrowed(path), Cow::Owned)
}

fn decode_folder_path(path: &str) -> Option<String> {
    let mut text = String::with_capacity(path.len());
    let mut rest = path;
    while let Some((plain, coded)) = rest.split_once('&') {
        text.push_str(plain);
        let (coded, after) = coded.split_once('-')?;
        if coded.is_empty() {
            text.push('&');
        } else {
            text.push_str(&decode_utf7_run(coded)?);
        }
        rest = after;
    }
    text.push_str(rest);
    Some(text)
}

/// Base64 without padding and with `,` for `/`, over UTF-16.
fn decode_utf7_run(coded: &str) -> Option<String> {
    let mut units = Vec::new();
    let (mut bits, mut count) = (0_u32, 0);
    for letter in coded.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 16 {
            count -= 16;
            units.push(u16::try_from((bits >> count) & 0xffff).ok()?);
            bits &= (1 << count) - 1;
        }
    }
    // A control character could not be typed as a name either.
    let text = String::from_utf16(&units).ok()?;
    (!text.contains(char::is_control)).then_some(text)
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
            let role = role_from_name(&folder_text(b.path), b.delimiter);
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
    fn folder_roles_from_names() {
        assert_eq!(role_from_name("INBOX", None), FolderRole::Other);
        assert_eq!(role_from_name("Papierkorb", None), FolderRole::Trash);
        assert_eq!(role_from_name("INBOX/Sent", Some("/")), FolderRole::Sent);
        assert_eq!(role_from_name("[Gmail]/Spam", Some("/")), FolderRole::Junk);
        assert_eq!(
            role_from_name("Projects/Sent", Some("/")),
            FolderRole::Other
        );
        assert_eq!(role_from_name("a/b/c", Some("/")), FolderRole::Other);
    }

    #[test]
    fn folder_names_are_readable() {
        for (path, text) in [
            ("INBOX.Rechnungen", "INBOX.Rechnungen"),
            ("Entw&APw-rfe", "Entwürfe"),
            ("B&APw-ro/M&APw-ller &- S&APY-hne", "Büro/Müller & Söhne"),
            ("&U,BTFw-", "台北"),
            ("&2D3eAA-", "😀"),
            // Not by the rules.
            ("Q&A", "Q&A"),
            ("a&b c-d", "a&b c-d"),
            ("&2D0-", "&2D0-"),
            ("&AAo-", "&AAo-"),
        ] {
            assert_eq!(folder_text(path), text);
        }
        let drafts = FolderBox {
            path: "Entw&APw-rfe",
            delimiter: None,
            special_use: None,
        };
        let role = infer_special_uses(&[drafts]);
        assert_eq!(role, [Some("\\Drafts".to_owned())]);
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
