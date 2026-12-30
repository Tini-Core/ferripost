//! Mailboxes of others on the same server, such as `info@`.
//!
//! A server names the places where it shows them (RFC 2342, NAMESPACE). The
//! first folder level below such a place is a mailbox.

use ferripost_core::{AppError, folder_text};
use tokio_util::sync::CancellationToken;

use super::wire_parse::unescape_imap_quoted;
use super::{ImapFolderInfo, ImapSession};

/// A place where a server shows folders that are not the user's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedNamespace {
    /// The start of all paths there, with the delimiter at its end.
    pub prefix: String,
    pub delimiter: String,
}

impl SharedNamespace {
    pub(super) fn holds(&self, path: &str) -> bool {
        path.starts_with(&self.prefix) || Some(path) == self.prefix.strip_suffix(&self.delimiter)
    }
}

/// A mailbox that the user may open besides their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundMailbox {
    /// Its folder on the server, as IMAP writes it.
    pub root: String,
    pub delimiter: String,
    /// What the server calls it, often its address.
    pub name: String,
}

/// Looks for mailboxes that others share with this account.
pub async fn find_shared_mailboxes(
    session: &dyn ImapSession,
    cancel: &CancellationToken,
) -> Result<Vec<FoundMailbox>, AppError> {
    let mut found: Vec<FoundMailbox> = Vec::new();
    for place in session.shared_namespaces(cancel).await? {
        for folder in session.list_folders_below(&place.prefix, cancel).await? {
            let below = folder.path.strip_prefix(&place.prefix);
            let first = below.and_then(|path| path.split(&place.delimiter).next());
            let Some(first) = first.filter(|first| !first.is_empty() && is_selectable(&folder))
            else {
                continue;
            };
            let root = format!("{}{first}", place.prefix);
            if !found.iter().any(|known| known.root == root) {
                found.push(FoundMailbox {
                    root,
                    delimiter: place.delimiter.clone(),
                    name: folder_text(first).into_owned(),
                });
            }
        }
    }
    Ok(found)
}

pub(super) fn is_selectable(folder: &ImapFolderInfo) -> bool {
    let mut flags = folder.flags.iter();
    !flags.any(|flag| {
        flag.eq_ignore_ascii_case("\\Noselect") || flag.eq_ignore_ascii_case("\\NonExistent")
    })
}

/// Reads the places for folders of other users and for shared folders from the
/// answer to `NAMESPACE`. imap-proto does not know this answer. What can't be
/// read counts as no such place.
pub(super) fn parse_namespaces(frames: &[Vec<u8>]) -> Vec<SharedNamespace> {
    const START: &[u8] = b"* NAMESPACE ";
    let answer = frames.iter().find_map(|frame| {
        let start = frame.get(..START.len())?;
        start.eq_ignore_ascii_case(START).then(|| {
            let rest = &frame[START.len()..];
            Reader { rest }.namespaces()
        })
    });
    answer.flatten().unwrap_or_default()
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    /// The user's own places come first, then those of others, then shared ones.
    fn namespaces(mut self) -> Option<Vec<SharedNamespace>> {
        self.places()?;
        let mut places = self.places()?;
        places.extend(self.places()?);
        places.retain(|place| !place.prefix.is_empty());
        Some(places)
    }

    fn places(&mut self) -> Option<Vec<SharedNamespace>> {
        self.skip_spaces();
        if self.take_nil() {
            return Some(Vec::new());
        }
        self.expect(b'(')?;
        let mut places = Vec::new();
        loop {
            self.skip_spaces();
            if self.expect(b')').is_some() {
                return Some(places);
            }
            self.expect(b'(')?;
            let prefix = self.string()?;
            self.skip_spaces();
            if self.take_nil() {
                // Without a delimiter there are no mailboxes below.
                self.skip_extensions()?;
                continue;
            }
            let delimiter = self.string()?;
            self.skip_extensions()?;
            places.push(SharedNamespace { prefix, delimiter });
        }
    }

    fn skip_spaces(&mut self) {
        while let Some((b' ', rest)) = self.rest.split_first() {
            self.rest = rest;
        }
    }

    fn take_nil(&mut self) -> bool {
        let nil = self
            .rest
            .get(..3)
            .is_some_and(|word| word.eq_ignore_ascii_case(b"NIL"));
        if nil {
            self.rest = &self.rest[3..];
        }
        nil
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        let (first, rest) = self.rest.split_first()?;
        if *first != byte {
            return None;
        }
        self.rest = rest;
        Some(())
    }

    /// A quoted string or a literal (`{5}` and the text on the next line).
    fn string(&mut self) -> Option<String> {
        self.skip_spaces();
        let (raw, rest) = match self.rest.split_first()? {
            (b'"', rest) => {
                let mut end = 0;
                while *rest.get(end)? != b'"' {
                    end += if rest[end] == b'\\' { 2 } else { 1 };
                }
                (unescape_imap_quoted(&rest[..end]), &rest[end + 1..])
            }
            (b'{', rest) => {
                let end = rest.iter().position(|byte| *byte == b'}')?;
                let length = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
                let text = rest[end + 1..].strip_prefix(b"\r\n")?;
                (text.get(..length)?.to_vec(), text.get(length..)?)
            }
            _ => return None,
        };
        self.rest = rest;
        String::from_utf8(raw).ok()
    }

    /// Everything up to the end of this place.
    fn skip_extensions(&mut self) -> Option<()> {
        let mut depth = 0;
        loop {
            self.skip_spaces();
            match self.rest.first()? {
                b'"' | b'{' => {
                    self.string()?;
                }
                byte => {
                    let byte = *byte;
                    self.rest = &self.rest[1..];
                    match (byte, depth) {
                        (b'(', _) => depth += 1,
                        (b')', 0) => return Some(()),
                        (b')', _) => depth -= 1,
                        _ => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(answer: &str) -> Vec<(String, String)> {
        let frames = [b"* 3 EXISTS\r\n".to_vec(), answer.as_bytes().to_vec()];
        parse_namespaces(&frames)
            .into_iter()
            .map(|place| (place.prefix, place.delimiter))
            .collect()
    }

    #[test]
    fn places_of_others_are_read_and_own_ones_left_out() {
        let shared = |prefix: &str, delimiter: &str| (prefix.to_owned(), delimiter.to_owned());
        // mailcow (Dovecot)
        assert_eq!(
            read("* NAMESPACE ((\"\" \"/\")) ((\"Shared/\" \"/\")) NIL\r\n"),
            [shared("Shared/", "/")]
        );
        // Cyrus, with extensions
        assert_eq!(
            read(
                "* namespace ((\"INBOX.\" \".\")(\"~\" NIL)) ((\"user.\" \".\" \"X-P\" (\"a)\" \"b\"))) \
                 ((\"Shared Folders.\" \".\"))\r\n"
            ),
            [shared("user.", "."), shared("Shared Folders.", ".")]
        );
        assert_eq!(
            read("* NAMESPACE NIL (({7}\r\nOt\"her/ \"\\\\\")) NIL\r\n"),
            [shared("Ot\"her/", "\\")]
        );
        assert!(read("* NAMESPACE ((\"\" \"/\")) NIL NIL\r\n").is_empty());
    }

    #[test]
    fn a_broken_answer_names_no_places() {
        let whole =
            "* NAMESPACE ((\"\" \"/\")) ((\"Shared/\" \"/\" \"X\" (\"y\"))) ((\"P/\" {1}\r\n/))";
        assert_eq!(read(whole).len(), 2);
        for end in 0..whole.len() {
            assert!(read(&whole[..end]).is_empty(), "{}", &whole[..end]);
        }
        assert!(read("* NAMESPACE NIL ((\"a\" {99999999999999999999}\r\n)) NIL").is_empty());
    }
}
