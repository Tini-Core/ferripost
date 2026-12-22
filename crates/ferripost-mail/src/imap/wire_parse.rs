//! Pure IMAP wire-response parsing built on `imap-proto` (RFC 3501, 4551,
//! 6154, 7162 + Gmail X-GM-EXT-1). Functions take complete raw response
//! frames (CRLF-terminated, literals already assembled by the frame reader in
//! `wire.rs`) and return owned, typed values. No I/O happens here; protocol
//! violations map to [`AppError::Unavailable`] so callers fail closed without
//! advancing sync cursors.

use std::borrow::Cow;

use ferripost_core::AppError;
use ferripost_db::repos::messages::Recipient;
use imap_proto::{
    Address, AttributeValue, BodyContentCommon, BodyContentSinglePart, BodyStructure, Capability,
    ContentEncoding, Envelope, MailboxDatum, MessageSection, NameAttribute, Response, ResponseCode,
    SectionPath, Status,
};

use super::{
    BodyStructurePart, ImapEnvelope, ImapFlagUpdate, ImapFolderInfo, MailboxStatus, VanishedRange,
};

/// Maximum references retained per message.
const MAX_REFERENCES: usize = 100;
/// Bound for a single header-block parse through `mail-parser`.
const MAX_HEADER_BLOCK_BYTES: usize = 512 * 1024;
/// Bound on emitted BODYSTRUCTURE parts (hostile-server memory guard).
const MAX_BODY_PARTS: usize = 4096;
/// Maximum parenthesis nesting depth in a raw response frame. imap-proto's
/// `BodyStructure::parse` recurses per nesting level with no depth limit; a
/// hostile server can overflow the stack (process abort) well before our
/// iterative `walk_bodystructure` ever runs. Keep headroom on a 2 MiB debug stack, where 60 levels can abort.
pub const MAX_IMAP_PAREN_DEPTH: usize = 24;

/// Fast pure byte scanner that rejects frames whose parenthesis nesting
/// depth (outside quoted strings and literals) exceeds `max_depth`. Runs
/// BEFORE `imap_proto::Response::parse` so a hostile server cannot trigger a
/// stack overflow inside the recursive body-structure parser.
pub fn check_paren_depth(frame: &[u8], max_depth: usize) -> Result<(), AppError> {
    let mut depth: usize = 0;
    let mut i = 0;
    let n = frame.len();
    while i < n {
        match frame[i] {
            b'"' => {
                // Quoted string: skip to the closing quote, respecting
                // `\"` and `\\` escapes.
                i += 1;
                while i < n {
                    match frame[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'{' => {
                // Possible literal marker `{N}\r\n` (or `{N+}\r\n`): skip
                // exactly N bytes of literal data.
                if let Some((lit_len, marker_end)) = scan_literal_marker(&frame[i..]) {
                    i = i
                        .checked_add(marker_end)
                        .and_then(|offset| offset.checked_add(lit_len))
                        .filter(|end| *end <= n)
                        .ok_or(AppError::InvalidInput)?;
                } else {
                    i += 1;
                }
            }
            b'(' => {
                depth += 1;
                if depth > max_depth {
                    return Err(AppError::InvalidInput);
                }
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Scan a `{N}\r\n` or `{N+}\r\n` literal marker at the start of `bytes`.
/// Returns `(literal_length, marker_byte_length)` when a valid marker is
/// found, `None` otherwise.
fn scan_literal_marker(bytes: &[u8]) -> Option<(usize, usize)> {
    // bytes[0] == b'{'
    let close = bytes.iter().take(23).position(|&b| b == b'}')?;
    if close == 1 {
        return None;
    }
    let digits = &bytes[1..close];
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Must be followed by \r\n.
    if bytes.len() < close + 3 || &bytes[close + 1..close + 3] != b"\r\n" {
        return None;
    }
    let len = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((len, close + 3))
}

/// Parse one complete raw response frame into an owned [`Response`]. The
/// frame MUST include its trailing CRLF (imap-proto uses streaming parsers);
/// trailing garbage after a complete response is rejected.
///
/// Hardening (P0-2): a paren-depth pre-scan rejects hostile nesting before
/// imap-proto's recursive parser runs, and `catch_unwind` contains any
/// residual panic inside imap-proto (e.g. `INTERNALDATE NIL`) so a single
/// bad frame can never abort the process.
pub fn parse_frame(buf: &[u8]) -> Result<Response<'static>, AppError> {
    check_paren_depth(buf, MAX_IMAP_PAREN_DEPTH)?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Response::parse(buf)));
    match result {
        Ok(Ok(([], response))) => Ok(response.into_owned()),
        _ => Err(AppError::InvalidInput),
    }
}

/// Uppercased capability names from a CAPABILITY response or `[CAPABILITY ..]`
/// response code.
pub fn capability_names(caps: &[Capability]) -> Vec<String> {
    caps.iter()
        .map(|c| match c {
            Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
            Capability::Auth(mech) => format!("AUTH={}", mech.to_ascii_uppercase()),
            Capability::Atom(atom) => atom.to_ascii_uppercase(),
        })
        .collect()
}

/// Case-insensitive capability lookup over recorded (uppercased) names.
pub fn has_capability(capabilities: &[String], name: &str) -> bool {
    capabilities.iter().any(|c| c.eq_ignore_ascii_case(name))
}

/// The status of a tagged completion line.
pub fn tagged_status<'r>(response: &'r Response<'static>) -> Option<&'r Status> {
    match response {
        Response::Done { status, .. } => Some(status),
        _ => None,
    }
}

/// Render a LIST name attribute in its wire form (with leading backslash).
fn name_attribute_str(attr: &NameAttribute) -> String {
    match attr {
        NameAttribute::NoInferiors => "\\Noinferiors".to_owned(),
        NameAttribute::NoSelect => "\\Noselect".to_owned(),
        NameAttribute::Marked => "\\Marked".to_owned(),
        NameAttribute::Unmarked => "\\Unmarked".to_owned(),
        NameAttribute::All => "\\All".to_owned(),
        NameAttribute::Archive => "\\Archive".to_owned(),
        NameAttribute::Drafts => "\\Drafts".to_owned(),
        NameAttribute::Flagged => "\\Flagged".to_owned(),
        NameAttribute::Junk => "\\Junk".to_owned(),
        NameAttribute::Sent => "\\Sent".to_owned(),
        NameAttribute::Trash => "\\Trash".to_owned(),
        NameAttribute::Extension(raw) => raw.to_string(),
        // Future-proofing for #[non_exhaustive]: unreachable today because
        // Extension covers every unknown backslash atom.
        _ => "\\Unknown".to_owned(),
    }
}

/// True when a LIST name attribute is an RFC 6154 SPECIAL-USE attribute.
fn is_special_use(attr: &NameAttribute) -> bool {
    matches!(
        attr,
        NameAttribute::All
            | NameAttribute::Archive
            | NameAttribute::Drafts
            | NameAttribute::Flagged
            | NameAttribute::Junk
            | NameAttribute::Sent
            | NameAttribute::Trash
    )
}

/// Parse the untagged frames of a `LIST` command into folder infos.
pub fn parse_list(frames: &[Vec<u8>]) -> Result<Vec<ImapFolderInfo>, AppError> {
    let mut folders = Vec::new();
    for frame in frames {
        if let Response::MailboxData(MailboxDatum::List(data)) = parse_frame(frame)? {
            let mut flags = Vec::new();
            let mut special_use = None;
            for attr in &data.name_attributes {
                let rendered = name_attribute_str(attr);
                if special_use.is_none() && is_special_use(attr) {
                    special_use = Some(rendered.clone());
                }
                flags.push(rendered);
            }
            folders.push(ImapFolderInfo {
                path: data.name.to_string(),
                delimiter: data.delimiter.map(|d| d.to_string()),
                special_use,
                flags,
            });
        }
    }
    Ok(folders)
}

/// Apply one SELECT-related response code to the in-progress status.
fn apply_select_code(
    code: &ResponseCode<'static>,
    status: &mut MailboxStatus,
    have_uidvalidity: &mut bool,
    have_uidnext: &mut bool,
) {
    match code {
        ResponseCode::UidValidity(v) => {
            status.uidvalidity = u64::from(*v);
            *have_uidvalidity = true;
        }
        ResponseCode::UidNext(v) => {
            status.uidnext = u64::from(*v);
            *have_uidnext = true;
        }
        ResponseCode::HighestModSeq(v) => status.highest_modseq = Some(*v),
        _ => {}
    }
}

/// Parse the untagged frames + tagged completion of a `SELECT` into a
/// [`MailboxStatus`]. `condstore` derives from CONDSTORE/QRESYNC capability
/// OR successful ENABLE (RFC 7162 §3.2.2); `qresync` is true ONLY when
/// `ENABLE QRESYNC` actually succeeded — never from capability advertisement
/// alone (RFC 7162 §3.2.3 requires ENABLE before VANISHED is usable).
pub fn parse_select(
    frames: &[Vec<u8>],
    tagged: &Response<'static>,
    capabilities: &[String],
    condstore_enabled: bool,
    qresync_enabled: bool,
) -> Result<MailboxStatus, AppError> {
    let has_condstore = has_capability(capabilities, "CONDSTORE");
    let has_qresync = has_capability(capabilities, "QRESYNC");
    let mut status = MailboxStatus {
        condstore: condstore_enabled || has_condstore || has_qresync,
        qresync: qresync_enabled,
        ..Default::default()
    };
    let mut have_uidvalidity = false;
    let mut have_uidnext = false;
    for frame in frames {
        match &parse_frame(frame)? {
            Response::MailboxData(MailboxDatum::Exists(n)) => status.exists = u64::from(*n),
            Response::Data { outcome, .. } => {
                if let Some(code) = &outcome.code {
                    apply_select_code(code, &mut status, &mut have_uidvalidity, &mut have_uidnext);
                }
            }
            _ => {}
        }
    }
    if let Response::Done { outcome, .. } = tagged
        && let Some(code) = &outcome.code
    {
        apply_select_code(code, &mut status, &mut have_uidvalidity, &mut have_uidnext);
    }
    if !have_uidvalidity || !have_uidnext {
        return Err(AppError::Unavailable);
    }
    Ok(status)
}

/// Extract `<...>` message IDs from a raw header value (same shape as
/// `extract_message_ids` in `mime.rs`).
fn extract_message_ids(raw: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            break;
        };
        let id = &after[..end];
        if !id.is_empty() && !id.contains('<') {
            ids.push(format!("<{id}>"));
        }
        rest = &after[end + 1..];
    }
    ids
}

/// Header fields decoded from a `BODY.PEEK[HEADER.FIELDS (...)]` literal via
/// `mail-parser` (handles RFC 2047 encoded words and folding).
#[derive(Default)]
pub struct HeaderFields {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub list_unsubscribe_url: Option<String>,
    pub list_unsubscribe_post: bool,
}

/// Parse a fetched header-fields block. Unparseable blocks yield defaults
/// (fail soft: the ENVELOPE still carries the core identity fields).
pub fn parse_header_fields(bytes: &[u8]) -> HeaderFields {
    let mut out = HeaderFields::default();
    if bytes.len() > MAX_HEADER_BLOCK_BYTES {
        return out;
    }
    let Some(message) = mail_parser::MessageParser::default().parse(bytes) else {
        return out;
    };
    out.message_id = message.message_id().map(str::to_owned);
    for (name, value) in message.headers_raw() {
        let value = value.trim();
        if name.eq_ignore_ascii_case("References") {
            let mut ids = extract_message_ids(value);
            if ids.len() > MAX_REFERENCES {
                ids = ids.split_off(ids.len() - MAX_REFERENCES);
            }
            out.references = ids;
        } else if name.eq_ignore_ascii_case("In-Reply-To") {
            out.in_reply_to = extract_message_ids(value).into_iter().next();
        } else if name.eq_ignore_ascii_case("List-Unsubscribe") {
            out.list_unsubscribe_url = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("List-Unsubscribe-Post") {
            out.list_unsubscribe_post = value
                .to_ascii_lowercase()
                .contains("list-unsubscribe=one-click");
        }
    }
    out
}

/// Unescape an IMAP quoted string's raw bytes: `\"` -> `"` and `\\` -> `\`.
/// imap-proto's `quoted` parser does NOT unescape, so ENVELOPE text arrives
/// with backslash escapes intact.
pub fn unescape_imap_quoted(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() && (raw[i + 1] == b'"' || raw[i + 1] == b'\\') {
            out.push(raw[i + 1]);
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

/// Decode RFC 2047 encoded-words (`=?UTF-8?Q?...?=`, `=?UTF-8?B?...?=`)
/// in a header value using `mail-parser` (zero hand-rolled codec). Falls
/// back to the input unchanged when it is plain ASCII or unparseable.
pub fn decode_rfc2047_header(raw: &str) -> String {
    if raw.is_ascii() && !raw.contains("=?") {
        return raw.to_owned();
    }
    let mut synthetic = Vec::with_capacity(raw.len() + 16);
    synthetic.extend_from_slice(b"Subject: ");
    synthetic.extend_from_slice(raw.as_bytes());
    synthetic.extend_from_slice(b"\r\n\r\n");
    match mail_parser::MessageParser::default().parse(&synthetic) {
        Some(message) => message
            .subject()
            .map(str::to_owned)
            .unwrap_or_else(|| raw.to_owned()),
        None => raw.to_owned(),
    }
}

/// Convert an IMAP ENVELOPE address list into flat recipients. Addresses are
/// lowercased; group syntax
/// (empty mailbox/host) is skipped. Display names are IMAP-unescaped and
/// RFC 2047-decoded.
fn to_recipients(list: Option<&[Address]>) -> Vec<Recipient> {
    let mut out = Vec::new();
    for addr in list.unwrap_or_default() {
        let (Some(mailbox), Some(host)) = (&addr.mailbox, &addr.host) else {
            continue;
        };
        if mailbox.is_empty() || host.is_empty() {
            continue;
        }
        let address = format!(
            "{}@{}",
            String::from_utf8_lossy(mailbox),
            String::from_utf8_lossy(host)
        )
        .to_lowercase();
        let name = addr.name.as_ref().and_then(|n| {
            let unescaped = unescape_imap_quoted(n);
            let trimmed = String::from_utf8_lossy(&unescaped).trim().to_owned();
            if trimmed.is_empty() {
                None
            } else {
                Some(decode_rfc2047_header(&trimmed))
            }
        });
        out.push(Recipient { name, address });
    }
    out
}

/// Parse an RFC 2822 date (ENVELOPE date) into epoch milliseconds via
/// `mail-parser` (handles obsolete zones and comments).
fn envelope_date_ms(raw: &[u8]) -> Option<i64> {
    if raw.len() > 256 {
        return None;
    }
    let mut synthetic = Vec::with_capacity(raw.len() + 16);
    synthetic.extend_from_slice(b"Date: ");
    synthetic.extend_from_slice(raw);
    synthetic.extend_from_slice(b"\r\n\r\n");
    let message = mail_parser::MessageParser::default().parse(&synthetic)?;
    message
        .date()
        .map(|d| d.to_timestamp().saturating_mul(1000))
}

/// Parse an IMAP `INTERNALDATE` value (`"06-May-2023 18:48:30 +0200"`) into
/// epoch milliseconds. The RFC 3501 format is fixed, so a deterministic
/// parser is used instead of a general date library.
fn internal_date_ms(raw: &str) -> Option<i64> {
    let inner = raw.trim().trim_matches('"');
    let (date_part, time_part) = inner.split_once(' ')?;
    let mut date_iter = date_part.split('-');
    let day: u32 = date_iter.next()?.parse().ok()?;
    let month = match date_iter.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1u32,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = date_iter.next()?.parse().ok()?;
    if date_iter.next().is_some() || !(1..=31).contains(&day) || !(1970..=9999).contains(&year) {
        return None;
    }
    let (time_str, zone) = time_part.split_once(' ')?;
    let mut time_iter = time_str.split(':');
    let hour: i64 = time_iter.next()?.parse().ok()?;
    let minute: i64 = time_iter.next()?.parse().ok()?;
    let second: i64 = time_iter.next()?.parse().ok()?;
    if time_iter.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let zone_bytes = zone.as_bytes();
    if zone_bytes.len() != 5 || !matches!(zone_bytes[0], b'+' | b'-') || !zone.is_ascii() {
        return None;
    }
    // Parse ASCII digits directly from bytes — ZERO string slicing (a
    // multi-byte UTF-8 zone like "+నx" must not panic on char boundaries).
    let zone_hour: i64 = std::str::from_utf8(&zone_bytes[1..3]).ok()?.parse().ok()?;
    let zone_minute: i64 = std::str::from_utf8(&zone_bytes[3..5]).ok()?.parse().ok()?;
    if zone_hour > 23 || zone_minute > 59 {
        return None;
    }
    let local = days_from_civil(year, month, day)
        .saturating_mul(86_400)
        .saturating_add(hour.saturating_mul(3600))
        .saturating_add(minute.saturating_mul(60))
        .saturating_add(second);
    let offset = zone_hour
        .saturating_mul(3600)
        .saturating_add(zone_minute.saturating_mul(60));
    let utc = if zone_bytes[0] == b'+' {
        local.saturating_sub(offset)
    } else {
        local.saturating_add(offset)
    };
    Some(utc.saturating_mul(1000))
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Apply an IMAP ENVELOPE structure to an in-progress [`ImapEnvelope`].
/// Subject and display names are IMAP-unescaped and RFC 2047-decoded.
fn apply_envelope(env: &mut ImapEnvelope, envelope: &Envelope<'static>) {
    env.subject = envelope.subject.as_ref().map(|s| {
        let unescaped = unescape_imap_quoted(s);
        decode_rfc2047_header(&String::from_utf8_lossy(&unescaped))
    });
    env.message_id = envelope
        .message_id
        .as_ref()
        .map(|s| String::from_utf8_lossy(s).into_owned());
    env.in_reply_to = envelope
        .in_reply_to
        .as_ref()
        .map(|s| String::from_utf8_lossy(s).into_owned());
    env.date = envelope.date.as_ref().and_then(|d| envelope_date_ms(d));
    if let Some(from) = envelope.from.as_deref() {
        let recipients = to_recipients(Some(from));
        if let Some(first) = recipients.first() {
            env.from_addr = Some(first.address.clone());
            env.from_name = first.name.clone().or_else(|| Some(first.address.clone()));
        }
    }
    env.to = to_recipients(envelope.to.as_deref());
    env.cc = to_recipients(envelope.cc.as_deref());
    env.reply_to = to_recipients(envelope.reply_to.as_deref());
}

/// Build one [`ImapEnvelope`] from a FETCH attribute list. Returns `None`
/// when the mandatory UID attribute is missing (protocol violation).
fn envelope_from_attrs(attrs: &[AttributeValue<'static>]) -> Option<ImapEnvelope> {
    let mut env = ImapEnvelope::default();
    let mut have_uid = false;
    let mut header_fields = HeaderFields::default();
    for attr in attrs {
        match attr {
            AttributeValue::Uid(uid) => {
                env.uid = *uid;
                have_uid = true;
            }
            AttributeValue::Flags(flags) => {
                for flag in flags {
                    if flag.eq_ignore_ascii_case("\\Seen") {
                        env.seen = true;
                    } else if flag.eq_ignore_ascii_case("\\Flagged") {
                        env.flagged = true;
                    } else if flag.eq_ignore_ascii_case("\\Answered") {
                        env.answered = true;
                    } else if flag.eq_ignore_ascii_case("\\Draft") {
                        env.draft = true;
                    }
                }
            }
            AttributeValue::InternalDate(raw) => env.internal_date = internal_date_ms(raw),
            AttributeValue::Rfc822Size(size) => env.size = Some(i64::from(*size)),
            AttributeValue::ModSeq(seq) => env.mod_seq = Some(*seq),
            AttributeValue::GmailMsgId(id) => env.gm_msgid = Some(id.to_string()),
            AttributeValue::GmailThrId(id) => env.gm_thrid = Some(id.to_string()),
            AttributeValue::Envelope(envelope) => apply_envelope(&mut env, envelope),
            AttributeValue::BodySection {
                section: Some(SectionPath::Full(MessageSection::Header)),
                data: Some(data),
                ..
            } => header_fields = parse_header_fields(data),
            _ => {}
        }
    }
    if !have_uid {
        return None;
    }
    // Header fields supplement (never override) the ENVELOPE identity.
    if env.message_id.is_none() {
        env.message_id = header_fields.message_id;
    }
    if env.in_reply_to.is_none() {
        env.in_reply_to = header_fields.in_reply_to;
    }
    if env.references.is_empty() {
        env.references = header_fields.references;
    }
    env.list_unsubscribe = header_fields.list_unsubscribe_url.is_some();
    env.list_unsubscribe_url = header_fields.list_unsubscribe_url;
    env.list_unsubscribe_post = header_fields.list_unsubscribe_post;
    Some(env)
}

/// Parse the untagged frames of a `UID FETCH ... (ENVELOPE ...)` command into
/// envelopes. Any frame that fails to parse, any FETCH response without a
/// UID, an out-of-range UID, or a duplicate UID invalidates the whole batch
/// (callers map that to [`super::ImapSyncBatch::Incomplete`]).
pub fn parse_envelopes(
    frames: &[Vec<u8>],
    uid_start: u32,
    uid_end: u32,
) -> Result<Vec<ImapEnvelope>, AppError> {
    let mut envelopes: Vec<ImapEnvelope> = Vec::new();
    for frame in frames {
        if let Response::Fetch(_, attrs) = parse_frame(frame)? {
            let Some(env) = envelope_from_attrs(&attrs) else {
                return Err(AppError::Unavailable);
            };
            if env.uid < uid_start || env.uid > uid_end {
                return Err(AppError::Unavailable);
            }
            if envelopes.iter().any(|e| e.uid == env.uid) {
                return Err(AppError::Unavailable);
            }
            envelopes.push(env);
        }
    }
    Ok(envelopes)
}

/// Parse the untagged frames of a `UID FETCH ... (UID FLAGS MODSEQ)`
/// CHANGEDSINCE command into flag updates.
pub fn parse_flag_updates(frames: &[Vec<u8>]) -> Result<Vec<ImapFlagUpdate>, AppError> {
    let mut updates = Vec::new();
    for frame in frames {
        if let Response::Fetch(_, attrs) = parse_frame(frame)? {
            let mut uid = None;
            let mut seen = false;
            let mut flagged = false;
            let mut answered = false;
            let mut mod_seq = None;
            for attr in &attrs {
                match attr {
                    AttributeValue::Uid(u) => uid = Some(*u),
                    AttributeValue::ModSeq(m) => mod_seq = Some(*m),
                    AttributeValue::Flags(flags) => {
                        for flag in flags {
                            if flag.eq_ignore_ascii_case("\\Seen") {
                                seen = true;
                            } else if flag.eq_ignore_ascii_case("\\Flagged") {
                                flagged = true;
                            } else if flag.eq_ignore_ascii_case("\\Answered") {
                                answered = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            let (Some(uid), Some(mod_seq)) = (uid, mod_seq) else {
                return Err(AppError::Unavailable);
            };
            updates.push(ImapFlagUpdate {
                uid,
                seen,
                flagged,
                answered,
                mod_seq,
            });
        }
    }
    Ok(updates)
}

/// Parse the untagged frames of a QRESYNC `VANISHED` fetch into UID ranges.
pub fn parse_vanished(frames: &[Vec<u8>]) -> Result<Vec<VanishedRange>, AppError> {
    let mut ranges = Vec::new();
    for frame in frames {
        if let Response::Vanished { uids, .. } = parse_frame(frame)? {
            for range in uids {
                ranges.push(VanishedRange {
                    start: *range.start(),
                    end: *range.end(),
                });
            }
        }
    }
    Ok(ranges)
}

/// Extract the literal bytes of a `BODY[...]`/`BODY.PEEK[...]` FETCH response
/// (used by `fetch_raw` and `fetch_part`). A missing literal is a protocol
/// violation.
pub fn extract_section_data(frames: &[Vec<u8>]) -> Result<Vec<u8>, AppError> {
    for frame in frames {
        if let Response::Fetch(_, attrs) = parse_frame(frame)? {
            for attr in &attrs {
                if let AttributeValue::BodySection {
                    data: Some(data), ..
                } = attr
                {
                    return Ok(data.to_vec());
                }
            }
        }
    }
    Err(AppError::Unavailable)
}

/// The whole messages in a FETCH of `(UID BODY.PEEK[])`, by UID. A message
/// that vanished in the meantime is simply not listed.
pub fn extract_raw_messages(frames: &[Vec<u8>]) -> Result<Vec<(u32, Vec<u8>)>, AppError> {
    let mut messages = Vec::new();
    for frame in frames {
        let Response::Fetch(_, attrs) = parse_frame(frame)? else {
            continue;
        };
        let mut uid = None;
        let mut source = None;
        for attr in attrs {
            match attr {
                AttributeValue::Uid(value) => uid = Some(value),
                AttributeValue::BodySection {
                    data: Some(data), ..
                } => source = Some(data.into_owned()),
                _ => {}
            }
        }
        if let (Some(uid), Some(source)) = (uid, source) {
            messages.push((uid, source));
        }
    }
    Ok(messages)
}

/// The lowest UID in the answer to a `UID SEARCH`, plain or extended.
pub fn lowest_search_uid(frames: &[Vec<u8>]) -> Option<u32> {
    frames
        .iter()
        .filter_map(|frame| {
            let line = String::from_utf8_lossy(frame).to_ascii_uppercase();
            if let Some(hits) = line.strip_prefix("* SEARCH") {
                return hits
                    .split_ascii_whitespace()
                    .filter_map(|uid| uid.parse().ok())
                    .min();
            }
            let hits = line.strip_prefix("* ESEARCH")?;
            let mut words = hits.split_ascii_whitespace();
            words.find(|word| *word == "MIN")?;
            words.next()?.parse().ok()
        })
        .min()
}

/// Render a content-transfer encoding in its wire form.
fn encoding_str(encoding: &ContentEncoding) -> String {
    match encoding {
        ContentEncoding::SevenBit => "7BIT".to_owned(),
        ContentEncoding::EightBit => "8BIT".to_owned(),
        ContentEncoding::Binary => "BINARY".to_owned(),
        ContentEncoding::Base64 => "BASE64".to_owned(),
        ContentEncoding::QuotedPrintable => "QUOTED-PRINTABLE".to_owned(),
        ContentEncoding::Other(other) => other.to_ascii_uppercase(),
    }
}

/// Look up a parameter (case-insensitive key) in a BODYSTRUCTURE param list.
fn param_value<'a>(params: &'a [(Cow<'_, str>, Cow<'_, str>)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_ref())
}

/// Extract the attachment filename of a part: Content-Disposition `filename`
/// first, then Content-Type `name`.
fn part_filename(common: &BodyContentCommon<'static>) -> Option<String> {
    if let Some(disposition) = &common.disposition
        && let Some(params) = &disposition.params
        && let Some(name) = param_value(params, "filename")
    {
        return Some(name.to_owned());
    }
    common
        .ty
        .params
        .as_ref()
        .and_then(|params| param_value(params, "name"))
        .map(str::to_owned)
}

/// Build the flat descriptor of a singlepart or message/rfc822 node.
fn describe_part(
    part_id: &str,
    mime_type: String,
    common: &BodyContentCommon<'static>,
    single: &BodyContentSinglePart<'static>,
) -> BodyStructurePart {
    BodyStructurePart {
        part_id: part_id.to_owned(),
        mime_type,
        filename: part_filename(common),
        content_id: single.id.as_ref().map(|id| id.to_string()),
        size: usize::try_from(single.octets).unwrap_or(usize::MAX),
        encoding: Some(encoding_str(&single.transfer_encoding)),
    }
}

/// Iteratively walk a BODYSTRUCTURE tree assigning RFC 3501 part IDs ("1", "1.1",
/// "1.2", "2", ...). Multipart containers are not emitted (they are not fetchable
/// leaves); singlepart and message/rfc822 nodes are. An explicit stack avoids
/// recursion-depth attacks from hostile servers.
pub fn walk_bodystructure(root: &BodyStructure<'static>) -> Vec<BodyStructurePart> {
    /// A pending node plus the part-ID prefix of its enclosing container.
    /// `None` means "top level: assign IDs starting at 1".
    struct Pending<'r> {
        node: &'r BodyStructure<'static>,
        prefix: Option<String>,
    }
    let mut out = Vec::new();
    let mut stack: Vec<Pending<'_>> = vec![Pending {
        node: root,
        prefix: None,
    }];
    while let Some(Pending { node, prefix }) = stack.pop() {
        if out.len() >= MAX_BODY_PARTS {
            break;
        }
        match node {
            BodyStructure::Multipart { bodies, .. } => {
                // Children are numbered 1..n within this container; push in
                // reverse so they pop in wire order.
                for (index, child) in bodies.iter().enumerate().rev() {
                    let child_prefix = Some(match &prefix {
                        None => (index + 1).to_string(),
                        Some(p) => format!("{p}.{}", index + 1),
                    });
                    stack.push(Pending {
                        node: child,
                        prefix: child_prefix,
                    });
                }
            }
            BodyStructure::Message {
                common,
                other,
                body,
                ..
            } => {
                // message/rfc822: the node itself is a fetchable part; the
                // encapsulated message's body parts are numbered relative to
                // the same prefix (RFC 3501 example: part 3 MESSAGE/RFC822
                // with a multipart body has parts 3.1, 3.2).
                let id = prefix.unwrap_or_else(|| "1".to_owned());
                out.push(describe_part(
                    &id,
                    "message/rfc822".to_owned(),
                    common,
                    other,
                ));
                stack.push(Pending {
                    node: body,
                    prefix: Some(id),
                });
            }
            BodyStructure::Basic { common, other, .. }
            | BodyStructure::Text { common, other, .. } => {
                let id = prefix.unwrap_or_else(|| "1".to_owned());
                let mime = format!(
                    "{}/{}",
                    common.ty.ty.to_ascii_lowercase(),
                    common.ty.subtype.to_ascii_lowercase()
                );
                out.push(describe_part(&id, mime, common, other));
            }
        }
    }
    out
}

/// Parse the untagged frames of a `UID FETCH ... (BODYSTRUCTURE)` command.
pub fn parse_bodystructure(frames: &[Vec<u8>]) -> Result<Vec<BodyStructurePart>, AppError> {
    for frame in frames {
        if let Response::Fetch(_, attrs) = parse_frame(frame)? {
            for attr in &attrs {
                if let AttributeValue::BodyStructure(structure) = attr {
                    return Ok(walk_bodystructure(structure));
                }
            }
        }
    }
    Err(AppError::Unavailable)
}

#[cfg(test)]
#[path = "wire_parse_tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) use tests::testkit;
