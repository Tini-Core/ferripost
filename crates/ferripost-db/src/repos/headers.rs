//! Message header details and sender domain verification (SEC-9).
//!
//! Header storage, sender domain verification and remote-image policy.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// Full header details of a message (ref: `MessageHeaderDetails`).
#[derive(Debug, Clone, Default)]
pub struct MessageHeaderDetails {
    pub message_id: i64,
    pub from_json: String,
    pub sender_json: String,
    pub to_json: String,
    pub cc_json: String,
    pub bcc_json: String,
    pub reply_to_json: String,
    pub raw_headers: String,
    pub raw_headers_truncated: bool,
    pub fetched_at: i64,
}

fn flag_int(flag: bool) -> i64 {
    if flag { 1 } else { 0 }
}

/// Store full header details for a message (loaded on expand, stays local).
pub fn store_message_header_details(
    db: &Connection,
    message_id: i64,
    details: &MessageHeaderDetails,
) -> Result<()> {
    db.execute(
        "INSERT INTO message_header_details
           (message_id, from_json, sender_json, to_json, cc_json, bcc_json,
            reply_to_json, raw_headers, raw_headers_truncated, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(message_id) DO UPDATE SET
           from_json = excluded.from_json, sender_json = excluded.sender_json,
           to_json = excluded.to_json, cc_json = excluded.cc_json,
           bcc_json = excluded.bcc_json, reply_to_json = excluded.reply_to_json,
           raw_headers = excluded.raw_headers,
           raw_headers_truncated = excluded.raw_headers_truncated,
           fetched_at = excluded.fetched_at",
        params![
            message_id,
            details.from_json,
            details.sender_json,
            details.to_json,
            details.cc_json,
            details.bcc_json,
            details.reply_to_json,
            details.raw_headers,
            flag_int(details.raw_headers_truncated),
            details.fetched_at,
        ],
    )?;
    Ok(())
}

/// Load the stored header details of a message.
pub fn get_message_header_details(
    db: &Connection,
    message_id: i64,
) -> Result<Option<MessageHeaderDetails>> {
    let row = db
        .query_row(
            "SELECT message_id, from_json, sender_json, to_json, cc_json, bcc_json,
                    reply_to_json, raw_headers, raw_headers_truncated, fetched_at
             FROM message_header_details WHERE message_id = ?1",
            params![message_id],
            |r| {
                Ok(MessageHeaderDetails {
                    message_id: r.get(0)?,
                    from_json: r.get(1)?,
                    sender_json: r.get(2)?,
                    to_json: r.get(3)?,
                    cc_json: r.get(4)?,
                    bcc_json: r.get(5)?,
                    reply_to_json: r.get(6)?,
                    raw_headers: r.get(7)?,
                    raw_headers_truncated: r.get::<_, i64>(8)? != 0,
                    fetched_at: r.get(9)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

// ---------------------------------------------------------------------------
// Sender domain verification (SEC-9)
// ---------------------------------------------------------------------------

/// Remove control and BiDi/direction characters without reinterpreting
/// visible header data (ref: `safeHeaderText`).
fn safe_header_text(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            let cp = c as u32;
            let unsafe_control = cp <= 0x08
                || cp == 0x0b
                || cp == 0x0c
                || (0x0e..=0x1f).contains(&cp)
                || (0x7f..=0x9f).contains(&cp);
            let unsafe_direction = cp == 0x061c
                || (0x200b..=0x200f).contains(&cp)
                || (0x202a..=0x202e).contains(&cp)
                || (0x2060..=0x2064).contains(&cp)
                || (0x2066..=0x206f).contains(&cp)
                || cp == 0xfeff;
            if unsafe_control || unsafe_direction {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

/// Collapse whitespace runs to single spaces and trim.
fn collapse_ws(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A parsed header field (name + unfolded value).
#[derive(Debug, Clone)]
pub(super) struct HeaderField {
    pub(super) name: String,
    pub(super) value: String,
}

/// Parse a raw header block into fields.
///
/// Line endings are normalized FIRST (splitting on CR and LF separately
/// would stop at the first CRLF — the empty segment between `\r` and `\n`),
/// then RFC 5322 folded continuation lines (`\r?\n[ \t]+`) are unfolded into
/// their field with a single space across the FULL header block, before any
/// field (e.g. the topmost `Authentication-Results`) is selected. Parsing
/// stops at the first empty line (end of headers).
pub(super) fn parse_header_fields(raw: &str) -> Vec<HeaderField> {
    let cleaned = safe_header_text(raw);
    let normalized = cleaned.replace("\r\n", "\n").replace('\r', "\n");
    let mut fields: Vec<HeaderField> = Vec::new();
    for line in normalized.split('\n') {
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // Folded continuation of the previous field.
            if let Some(last) = fields.last_mut() {
                last.value.push(' ');
                last.value.push_str(line.trim());
            }
            continue;
        }
        let Some(sep) = line.find(':') else {
            continue;
        };
        if sep == 0 {
            continue;
        }
        let name = line[..sep].trim();
        let value = collapse_ws(line[sep + 1..].trim());
        if !name.is_empty() {
            fields.push(HeaderField {
                name: name.to_string(),
                value,
            });
        }
    }
    fields
}

/// Extract the domain part from an address value (strips `<>`, takes the
/// part after the last `@`).
pub(super) fn domain_from_address(value: &str) -> Option<String> {
    let cleaned = value.replace(['<', '>'], "");
    let cleaned = cleaned.trim();
    let at = cleaned.rfind('@')?;
    let domain = &cleaned[at + 1..];
    let domain = domain
        .split([';', ' ', '\t'])
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    if domain.is_empty() {
        None
    } else {
        Some(domain.to_lowercase())
    }
}

/// True when `domain` equals `from_domain` or is a parent domain of it
/// (relaxed alignment: same organizational domain, not an unrelated host).
fn aligned_domain(domain: Option<&str>, from_domain: &str) -> bool {
    let Some(d) = domain else {
        return false;
    };
    let d = d.to_lowercase();
    let d = d.strip_suffix('.').unwrap_or(&d);
    from_domain == d || from_domain.ends_with(&format!(".{d}"))
}

// ---------------------------------------------------------------------------
// Authentication-Results parsing
//
// Result clauses are parsed ONLY from text outside RFC 5322 comments `(...)`
// AND outside quoted strings `"..."`: an attacker-controlled comment like
// `(expected dkim=pass)` or a quoted reason like `reason="dmarc=pass"` must
// never supply a bogus result. Quoted strings are still accepted as property
// VALUES (`header.from="example.com"`), just never as clause syntax.
// All matching works on the original characters (ASCII case folding of owned
// keys only) — no byte offsets from a lowercased copy are ever sliced back
// into the original string, so non-ASCII input cannot panic.
// ---------------------------------------------------------------------------

/// One lexed token of an Authentication-Results value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AuthToken {
    /// Bare word outside comments and quotes (may contain `key=value`).
    Word(String),
    /// Content of a quoted string (a potential property value).
    Quoted(String),
    /// `;` clause separator outside comments and quotes.
    Semicolon,
}

/// Lex an Authentication-Results value into tokens, skipping comment content
/// entirely and keeping quoted-string content as `Quoted` tokens.
///
/// Returns the tokens plus a `tainted` flag: RFC 7601 Authentication-Results
/// values are ASCII, so ANY non-ASCII character (including the U+FFFD that
/// `safe_header_text` substitutes for BiDi/control characters) taints the
/// value and the caller fails closed. Non-ASCII chars also act as word
/// separators so they can never glue themselves onto a property key.
pub(super) fn tokenize_auth_results(value: &str) -> (Vec<AuthToken>, bool) {
    let mut tokens: Vec<AuthToken> = Vec::new();
    let mut word = String::new();
    let mut quoted = String::new();
    let mut depth = 0u32;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut tainted = false;

    fn flush_word(tokens: &mut Vec<AuthToken>, word: &mut String) {
        let trimmed = word.trim();
        if !trimmed.is_empty() {
            tokens.push(AuthToken::Word(trimmed.to_string()));
        }
        word.clear();
    }

    for ch in value.chars() {
        if !ch.is_ascii() {
            tainted = true;
            if !in_quotes && depth == 0 {
                flush_word(&mut tokens, &mut word);
            }
            continue;
        }
        if escaped {
            // Escaped character: literal inside quotes/comments.
            if in_quotes {
                quoted.push(ch);
            } else if depth == 0 {
                word.push(ch);
            }
            escaped = false;
            continue;
        }
        if in_quotes {
            match ch {
                '\\' => escaped = true,
                '"' => {
                    in_quotes = false;
                    tokens.push(AuthToken::Quoted(std::mem::take(&mut quoted)));
                }
                _ => quoted.push(ch),
            }
            continue;
        }
        if depth > 0 {
            match ch {
                '\\' => escaped = true,
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => {
                flush_word(&mut tokens, &mut word);
                in_quotes = true;
            }
            '(' => {
                flush_word(&mut tokens, &mut word);
                depth = 1;
            }
            ';' => {
                flush_word(&mut tokens, &mut word);
                tokens.push(AuthToken::Semicolon);
            }
            c if c.is_whitespace() => flush_word(&mut tokens, &mut word),
            _ => word.push(ch),
        }
    }
    flush_word(&mut tokens, &mut word);
    (tokens, tainted)
}

/// One parsed `method=result` clause with its properties.
#[derive(Debug)]
pub(super) struct AuthClause {
    /// Lowercase method name, e.g. `dmarc`, `dkim`, `spf`.
    method: String,
    /// Lowercase result, e.g. `pass`, `fail`.
    result: String,
    /// Properties as `(lowercase key, value)`, e.g. `header.from`.
    props: Vec<(String, String)>,
}

impl AuthClause {
    pub(super) fn prop(&self, key: &str) -> Option<&str> {
        self.props
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Parse one `;`-separated segment into a clause. The first `key=value`
/// pair is the method result; further pairs are properties. Bare words
/// (e.g. a version number) and keyless quoted strings are ignored.
fn parse_auth_clause(tokens: &[&AuthToken]) -> Option<AuthClause> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let AuthToken::Word(w) = tokens[i] else {
            i += 1;
            continue;
        };
        let Some(eq) = w.find('=') else {
            i += 1;
            continue;
        };
        // `eq` is the byte index of an ASCII `=`, so both slices are on
        // char boundaries of the ORIGINAL string.
        let key = w[..eq].trim().to_lowercase();
        let rest = w[eq + 1..].trim();
        if key.is_empty() {
            i += 1;
            continue;
        }
        if !rest.is_empty() {
            pairs.push((key, rest.to_string()));
            i += 1;
            continue;
        }
        // Value sits in the next token (quoted or bare).
        match tokens.get(i + 1) {
            Some(AuthToken::Quoted(q)) => {
                pairs.push((key, q.clone()));
                i += 2;
            }
            Some(AuthToken::Word(w2)) => {
                pairs.push((key, w2.clone()));
                i += 2;
            }
            _ => i += 1,
        }
    }
    let (method, result) = pairs.first()?;
    if method.is_empty() || result.is_empty() {
        return None;
    }
    Some(AuthClause {
        method: method.clone(),
        result: result.to_lowercase(),
        props: pairs.into_iter().skip(1).collect(),
    })
}

/// Split lexed tokens into the `authserv-id` (first token before the first
/// `;`) and the result clauses.
pub(super) fn parse_auth_results(tokens: &[AuthToken]) -> (Option<String>, Vec<AuthClause>) {
    // The authserv-id is the first token; a leading `;` (or empty value)
    // means there is none.
    let authserv_id = match tokens.first() {
        Some(AuthToken::Word(w)) => Some(w.clone()),
        Some(AuthToken::Quoted(q)) => Some(q.clone()),
        _ => None,
    };

    let mut clauses = Vec::new();
    let mut segment: Vec<&AuthToken> = Vec::new();
    for t in tokens {
        match t {
            AuthToken::Semicolon => {
                if let Some(clause) = parse_auth_clause(&segment) {
                    clauses.push(clause);
                }
                segment.clear();
            }
            _ => segment.push(t),
        }
    }
    if let Some(clause) = parse_auth_clause(&segment) {
        clauses.push(clause);
    }
    (authserv_id, clauses)
}

/// Results the receiving server recorded, as written in the headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceivedChecks {
    /// Lowercase result words such as `pass` or `softfail`.
    pub spf: Option<String>,
    pub dkim: Option<String>,
    pub dmarc: Option<String>,
    /// `X-Spam-Flag` or `X-Spam-Status` says yes.
    pub spam_flag: bool,
}

/// Reads SPF, DKIM and DMARC from the topmost `Authentication-Results` header
/// and the spam filter's verdict. These are hints for warnings; decisions that
/// need a verified sender use [`is_sender_domain_verified`].
pub fn received_checks(raw_headers: &str) -> ReceivedChecks {
    let fields = parse_header_fields(raw_headers);
    let mut checks = ReceivedChecks {
        spam_flag: fields.iter().any(|field| {
            let name = field.name.to_ascii_lowercase();
            let value = field.value.to_ascii_lowercase();
            matches!(name.as_str(), "x-spam-flag" | "x-spam-status")
                && value
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .is_some_and(|word| word == "yes")
        }),
        ..ReceivedChecks::default()
    };
    let Some(results) = fields
        .iter()
        .find(|field| field.name.eq_ignore_ascii_case("authentication-results"))
    else {
        return checks;
    };
    let (tokens, _) = tokenize_auth_results(&results.value);
    let (_, clauses) = parse_auth_results(&tokens);
    for clause in clauses {
        let slot = match clause.method.as_str() {
            "spf" => &mut checks.spf,
            "dkim" => &mut checks.dkim,
            "dmarc" => &mut checks.dmarc,
            _ => continue,
        };
        // Several DKIM signatures: one that passes is enough.
        if slot.is_none() || clause.result == "pass" {
            *slot = Some(clause.result);
        }
    }
    checks
}

/// How many messages [`own_authserv_ids`] judges.
const AUTHSERV_SAMPLE: usize = 60;
/// How many of them may have arrived on one day. Whoever sends a flood of mail
/// fills a few days of the sample, not all of it.
const AUTHSERV_PER_DAY: usize = 3;
/// How many recent messages are looked through for the sample.
const AUTHSERV_SCAN: i64 = 5000;
/// How many sender domains must share a server name before it counts.
const AUTHSERV_MIN_DOMAINS: usize = 3;
/// On how many days mail with that server name must have arrived.
const AUTHSERV_MIN_DAYS: usize = 3;

/// Mail that one server says it has checked.
#[derive(Default)]
struct CheckedMail {
    count: usize,
    ids: HashSet<String>,
    domains: HashSet<String>,
    days: HashSet<i64>,
}

/// The names under which the account's own mail server signs its
/// `Authentication-Results`.
///
/// A provider stamps every message it delivers, so its name tops the headers
/// of most mail, from unrelated senders and on many days. A server that stamps
/// nothing leaves room for headers that senders forge, so a name on less than
/// half of the mail never counts. Days are those of the mail server, not of
/// the `Date` header. Without enough mail to tell, the list is empty and no
/// sender counts as verified.
pub fn own_authserv_ids(db: &Connection, account_id: i64) -> Result<Vec<String>> {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    let mut stmt = db.prepare_cached(
        "SELECT coalesce(m.internal_date, 0) / ?3, m.from_addr, h.raw_headers
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         JOIN message_header_details h ON h.message_id = m.id
         WHERE m.account_id = ?1 AND m.from_addr IS NOT NULL
           AND coalesce(f.special_use, '') NOT IN ('\\Sent', '\\Drafts', '\\Junk', '\\Trash')
         ORDER BY m.id DESC LIMIT ?2",
    )?;
    let mut seen = 0usize;
    let mut per_day: HashMap<i64, usize> = HashMap::new();
    let mut servers: HashMap<String, CheckedMail> = HashMap::new();
    let mut rows = stmt.query(params![account_id, AUTHSERV_SCAN, DAY_MS])?;
    while seen < AUTHSERV_SAMPLE
        && let Some(row) = rows.next()?
    {
        let day: i64 = row.get(0)?;
        let on_this_day = per_day.entry(day).or_default();
        if *on_this_day == AUTHSERV_PER_DAY {
            continue;
        }
        *on_this_day += 1;
        seen += 1;
        let Some(domain) = domain_from_address(&row.get::<_, String>(1)?) else {
            continue;
        };
        let fields = parse_header_fields(&row.get::<_, String>(2)?);
        let id = fields
            .iter()
            .find(|field| field.name.eq_ignore_ascii_case("authentication-results"))
            .and_then(|field| parse_auth_results(&tokenize_auth_results(&field.value).0).0);
        // Without an id the first token is already a result ("spf=pass").
        if let Some(id) = id.filter(|id| !id.contains('=')) {
            let id = id.to_lowercase();
            // Large providers spread one mailbox over several hosts.
            let server = ferripost_core::registrable_domain(&id).unwrap_or_else(|| id.clone());
            let checked = servers.entry(server).or_default();
            checked.count += 1;
            checked.ids.insert(id);
            checked.domains.insert(domain);
            checked.days.insert(day);
        }
    }
    Ok(servers
        .into_values()
        .filter(|checked| {
            checked.domains.len() >= AUTHSERV_MIN_DOMAINS
                && checked.days.len() >= AUTHSERV_MIN_DAYS
                && checked.count * 2 > seen
        })
        .flat_map(|checked| checked.ids)
        .collect())
}

/// Whether the receiving server authenticated the sender of a stored message.
pub fn is_message_sender_verified(db: &Connection, message_id: i64) -> Result<bool> {
    let mail: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT account_id, from_addr FROM messages WHERE id = ?1",
            [message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((account_id, from)) = mail else {
        return Ok(false);
    };
    let Some(headers) = get_message_header_details(db, message_id)? else {
        return Ok(false);
    };
    let trusted = own_authserv_ids(db, account_id)?;
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();
    Ok(is_sender_domain_verified(
        &headers,
        from.as_deref(),
        &trusted,
    ))
}

/// Was the From domain of this message authenticated by the receiving
/// server?
///
/// Header validation:
/// * The full header block is unfolded before the topmost
///   `Authentication-Results` header is selected, so folded continuation
///   lines (e.g. a folded `header.from=...`) are not dropped.
/// * `trusted_authserv_ids` must be NON-EMPTY — an empty list fails closed
///   instead of accepting any `authserv-id`.
/// * Result clauses are parsed only outside comments and quoted strings.
/// * Aligned identity is required: for `dmarc=pass`, a reported
///   `header.from` must align with the message's From domain; for
///   `dkim=pass`, `header.d`/`header.i` must be present and align (exact
///   match or parent domain — never an unrelated host).
///
/// Missing, truncated or unparsable headers yield `false`: decisions that
/// hinge on sender identity (e.g. the remote-image allowlist) must not
/// trust a spoofable From line.
pub fn is_sender_domain_verified(
    headers: &MessageHeaderDetails,
    from_addr: Option<&str>,
    trusted_authserv_ids: &[&str],
) -> bool {
    if headers.raw_headers_truncated || headers.raw_headers.is_empty() {
        return false;
    }
    // Fail closed: without a trust list no authserv-id can be verified.
    if trusted_authserv_ids.is_empty() {
        return false;
    }
    let Some(from_addr) = from_addr else {
        return false;
    };
    let Some(from_domain) = domain_from_address(from_addr) else {
        return false;
    };

    let fields = parse_header_fields(&headers.raw_headers);
    let Some(primary) = fields
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case("authentication-results"))
    else {
        return false;
    };

    // RFC 7601 values are ASCII; any non-ASCII byte taints the header and
    // fails closed (this also neutralizes BiDi/control characters that
    // `safe_header_text` replaced with U+FFFD).
    let (tokens, tainted) = tokenize_auth_results(&primary.value);
    if tainted {
        return false;
    }
    let (authserv_id, clauses) = parse_auth_results(&tokens);
    let Some(authserv_id) = authserv_id else {
        return false;
    };
    let trusted = trusted_authserv_ids
        .iter()
        .any(|t| t.eq_ignore_ascii_case(authserv_id.trim()));
    if !trusted {
        return false;
    }

    // DMARC pass: a reported header.from must align with the From we show.
    for clause in &clauses {
        if clause.method == "dmarc" && clause.result == "pass" {
            return match clause.prop("header.from") {
                Some(header_from) => {
                    let hf_domain = domain_from_address(header_from)
                        .unwrap_or_else(|| header_from.to_lowercase());
                    aligned_domain(Some(hf_domain.trim_end_matches('.')), &from_domain)
                }
                None => true,
            };
        }
    }

    // DKIM pass: the signing domain must be present and aligned with the
    // From domain (exact match or parent domain).
    for clause in &clauses {
        if clause.method == "dkim" && clause.result == "pass" {
            let Some(signer) = clause.prop("header.d").or_else(|| clause.prop("header.i")) else {
                continue;
            };
            let signer = signer.trim_start_matches('@').trim();
            let signer_domain =
                domain_from_address(signer).unwrap_or_else(|| signer.to_lowercase());
            if aligned_domain(Some(signer_domain.trim_end_matches('.')), &from_domain) {
                return true;
            }
        }
    }
    false
}

/// Remote-image allowlist decision.
///
/// * Always `false` for end-to-end encrypted messages (EFAIL: a request
///   would tell the sender the mail was decrypted).
/// * When `local_only` is set, no automatic remote images at all.
/// * Otherwise allowed when the global default is on, or the sender is on
///   the per-sender allowlist — and, when `verified_only` is set (the
///   default), only if [`is_sender_domain_verified`] confirms the From
///   domain.
#[allow(clippy::too_many_arguments)]
pub fn is_remote_images_allowed(
    local_only: bool,
    remote_default: bool,
    verified_only: bool,
    sender_allowlisted: bool,
    e2e_encrypted: bool,
    headers: Option<&MessageHeaderDetails>,
    from_addr: Option<&str>,
    trusted_authserv_ids: &[&str],
) -> bool {
    if local_only || e2e_encrypted {
        return false;
    }
    if remote_default {
        return true;
    }
    if !sender_allowlisted {
        return false;
    }
    if !verified_only {
        return true;
    }
    match headers {
        Some(h) => is_sender_domain_verified(h, from_addr, trusted_authserv_ids),
        None => false,
    }
}
