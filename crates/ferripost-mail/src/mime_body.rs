//! The text of a mail: all parts that belong to it, in readable letters.

use std::borrow::Cow;

use mail_parser::decoders::base64::base64_decode;
use mail_parser::decoders::charsets::map::charset_decoder;
use mail_parser::decoders::html::html_to_text;
use mail_parser::decoders::quoted_printable::quoted_printable_decode;
use mail_parser::{Encoding, Message, MessagePart, MimeHeaders, PartType};

/// How far into a mail its own note about the letters may stand.
const META_SEARCH: usize = 4096;

/// The HTML of a mail, or `None` for a mail that is only text. Some programs
/// send a part before and one after each picture, and mailing lists add their
/// footer as a part of its own.
pub(crate) fn html_body(message: &Message<'_>) -> Option<String> {
    let parts: Vec<&MessagePart<'_>> = message.html_bodies().collect();
    if !parts.iter().any(|part| part.is_text_html()) {
        return None;
    }
    let html = parts.into_iter().filter_map(|part| match &part.body {
        PartType::Html(html) => Some(readable(message, part, html).into_owned()),
        PartType::Text(text) if !text.trim().is_empty() => {
            let text = readable(message, part, text)
                .trim()
                .replace('&', "&amp;")
                .replace('<', "&lt;");
            Some(format!("<div style=\"white-space:pre-wrap\">{text}</div>"))
        }
        _ => None,
    });
    Some(html.collect::<Vec<_>>().join("\n"))
}

/// The mail as plain text, made from its HTML where it has nothing else.
pub(crate) fn text_body(message: &Message<'_>) -> Option<String> {
    let text = message
        .text_bodies()
        .filter_map(|part| match &part.body {
            PartType::Text(text) => Some(readable(message, part, text).into_owned()),
            PartType::Html(html) => Some(html_to_text(&readable(message, part, html))),
            _ => None,
        })
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!text.is_empty()).then_some(text)
}

/// Repairs text whose letters are declared wrong or not at all, the way
/// browsers do.
fn readable<'a>(message: &Message<'_>, part: &MessagePart<'_>, text: &'a str) -> Cow<'a, str> {
    let declared = part
        .content_type()
        .and_then(|content_type| content_type.attribute("charset"))
        .unwrap_or_default();
    if charset_decoder(declared.as_bytes()).is_some() {
        return with_windows_punctuation(text);
    }
    let named_inside = matches!(part.body, PartType::Html(_))
        .then(|| charset_in_html(text))
        .flatten()
        .filter(|_| declared.is_empty())
        .filter(|name| charset_decoder(name.as_bytes()).is_some());
    let has_letters = !text.is_ascii();
    let is_utf8 = has_letters && !text.contains(char::REPLACEMENT_CHARACTER);
    let charset = match named_inside {
        // Text in UTF-8 is never valid by accident.
        Some(name) if !is_utf8 => name,
        _ if has_letters && !is_utf8 && mostly_broken(text) => "windows-1252",
        _ => return Cow::Borrowed(text),
    };
    let decoded = part_bytes(message, part)
        .zip(charset_decoder(charset.as_bytes()))
        .map(|(bytes, decode)| decode(&bytes));
    match decoded {
        Some(decoded) => Cow::Owned(with_windows_punctuation(&decoded).into_owned()),
        None => Cow::Borrowed(text),
    }
}

/// Whether more letters are lost than readable. A single broken one is only
/// damage on the way.
fn mostly_broken(text: &str) -> bool {
    let (broken, fine) = text
        .chars()
        .filter(|c| !c.is_ascii())
        .partition::<Vec<char>, _>(|c| *c == char::REPLACEMENT_CHARACTER);
    broken.len() > fine.len()
}

/// Latin-1 has control characters where Windows has quotes, dashes and the
/// euro sign. No mail means the control characters.
fn with_windows_punctuation(text: &str) -> Cow<'_, str> {
    let is_control = |c: char| ('\u{80}'..='\u{9f}').contains(&c);
    let Some(decode) = charset_decoder(b"windows-1252").filter(|_| text.contains(is_control))
    else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match u8::try_from(c) {
            Ok(byte) if is_control(c) => out.push_str(&decode(&[byte])),
            _ => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// The charset that a `<meta>` element at the start names.
fn charset_in_html(html: &str) -> Option<&str> {
    let end = html.floor_char_boundary(META_SEARCH);
    let start = html[..end].to_ascii_lowercase().find("charset=")? + "charset=".len();
    html[start..end]
        .trim_start_matches(['"', '\'', ' '])
        .split(|c: char| !c.is_ascii_alphanumeric() && !"-_:.".contains(c))
        .next()
        .filter(|name| !name.is_empty())
}

/// The content of a part before its letters were decoded.
fn part_bytes(message: &Message<'_>, part: &MessagePart<'_>) -> Option<Vec<u8>> {
    let start = usize::try_from(part.offset_body).ok()?;
    let end = usize::try_from(part.offset_end).ok()?;
    let raw = message.raw_message.get(start..end)?;
    match part.encoding {
        Encoding::None => Some(raw.to_vec()),
        Encoding::QuotedPrintable => quoted_printable_decode(raw),
        Encoding::Base64 => base64_decode(raw),
    }
}

#[cfg(test)]
#[path = "mime_body_tests.rs"]
mod tests;
