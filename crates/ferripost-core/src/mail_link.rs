//! `mailto:` links (RFC 6068): who gets the mail that a link starts, and what
//! it says.
//!
//! A link comes from a website or a stranger's mail. It only fills in the
//! fields that the user sees before sending. Everything else that a link can
//! name, such as a file to attach, is ignored.

use url::Url;

use crate::link_check::percent_decode_str;
use crate::{EmailAddress, mail_request::strip_invisible};

/// Longer than any text that a person puts into a link.
const MAX_LINK_BYTES: usize = 256 * 1024;
const MAX_RECIPIENTS: usize = 1_000;

/// The mail that a link starts.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MailLink {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    /// Names something as a recipient that is no address.
    pub has_unusable_recipient: bool,
}

/// Whether a link starts a mail.
pub fn is_mail_link(href: &str) -> bool {
    Url::parse(href.trim()).is_ok_and(|url| url.scheme() == "mailto")
}

impl MailLink {
    /// `None` if `href` is no `mailto:` link or far too long.
    pub fn parse(href: &str) -> Option<Self> {
        if href.len() > MAX_LINK_BYTES {
            return None;
        }
        let mut link = Self::default();
        for (name, value) in fields(href)? {
            let value = strip_invisible(&value);
            match name.as_str() {
                "to" => link.has_unusable_recipient |= add_recipients(&mut link.to, &value),
                "cc" => link.has_unusable_recipient |= add_recipients(&mut link.cc, &value),
                "bcc" => link.has_unusable_recipient |= add_recipients(&mut link.bcc, &value),
                "subject" => link.subject = one_line(&value),
                "body" => {
                    if !link.text.is_empty() {
                        link.text.push('\n');
                    }
                    link.text
                        .push_str(&value.replace("\r\n", "\n").replace('\r', "\n"));
                }
                _ => {}
            }
        }
        let recipients = link.to.len() + link.cc.len() + link.bcc.len();
        (recipients <= MAX_RECIPIENTS).then_some(link)
    }
}

/// The names in lower case and the decoded values. The address before the `?`
/// is a `to` as well.
fn fields(href: &str) -> Option<Vec<(String, String)>> {
    let url = Url::parse(href.trim()).ok()?;
    // A `#` that nobody encoded belongs to the text, as in "Order #5". So the
    // fragment counts too.
    let rest = url.as_str().strip_prefix("mailto:")?;
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    // Some websites write `mailto://`.
    let address = percent_decode_str(address.trim_start_matches('/'));
    let more = query
        .split('&')
        .filter_map(|field| field.split_once('='))
        .map(|(name, value)| {
            (
                percent_decode_str(name).to_lowercase(),
                percent_decode_str(value),
            )
        });
    Some(
        std::iter::once(("to".to_owned(), address))
            .chain(more)
            .collect(),
    )
}

/// The parts of a list of recipients, without the names before `<…>`.
fn listed(list: &str) -> impl Iterator<Item = &str> {
    list.split([',', ';'])
        .map(|part| {
            let named = part
                .rsplit_once('<')
                .and_then(|(_, address)| address.split_once('>'));
            named.map_or(part, |(address, _)| address).trim()
        })
        .filter(|part| !part.is_empty())
}

/// Returns whether something in the list is no address.
fn add_recipients(field: &mut Vec<String>, list: &str) -> bool {
    let mut unusable = false;
    for address in listed(list) {
        match EmailAddress::parse(address) {
            Ok(_) => field.push(address.to_owned()),
            Err(_) => unusable = true,
        }
    }
    unusable
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Everyone whom a `mailto:` link names, hidden recipients and unusable
/// addresses too. Empty for any other link.
pub(crate) fn named_recipients(href: &str) -> Vec<String> {
    let fields = fields(href).unwrap_or_default();
    fields
        .iter()
        .filter(|(name, _)| matches!(name.as_str(), "to" | "cc" | "bcc"))
        .flat_map(|(_, list)| listed(list))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(href: &str) -> MailLink {
        MailLink::parse(href).expect(href)
    }

    #[test]
    fn all_visible_fields_are_read() {
        let link = link(
            "MAILTO:ada@x.example,Bob%40y.example?CC=c@x.example&bcc=d@x.example;e@x.example\
             &to=f@x.example&subject=a+b%20%26%20c%3D&body=Hello%0D%0Aline%0Aend",
        );
        assert_eq!(link.to, ["ada@x.example", "Bob@y.example", "f@x.example"]);
        assert_eq!(link.cc, ["c@x.example"]);
        assert_eq!(link.bcc, ["d@x.example", "e@x.example"]);
        assert_eq!(link.subject, "a+b & c=");
        assert_eq!(link.text, "Hello\nline\nend");
        assert!(!link.has_unusable_recipient);
    }

    #[test]
    fn links_as_websites_really_write_them() {
        assert_eq!(link("mailto://ada@x.example").to, ["ada@x.example"]);
        assert_eq!(link(" mailto:ada@x.example ").to, ["ada@x.example"]);
        assert_eq!(
            link("mailto:Ada%20Lovelace%20<ada@x.example>").to,
            ["ada@x.example"]
        );
        assert_eq!(
            link("mailto:a@x.example?subject=Order #5&body=x").subject,
            "Order #5"
        );
        // Old websites encode umlauts as Latin-1.
        for href in [
            "mailto:?subject=M%FCll",
            "mailto:?subject=M%C3%BCll",
            "mailto:?subject=Müll",
        ] {
            assert_eq!(link(href).subject, "Müll", "{href}");
        }
        assert!(link("mailto:") == MailLink::default());
        assert_eq!(link("mailto:?subject=100%").subject, "100%");
    }

    #[test]
    fn nothing_but_the_visible_fields_counts() {
        let plain = link("mailto:ada@x.example");
        for extra in [
            "attach=/etc/passwd",
            "attachment=file:///etc/passwd",
            "from=boss@x.example",
            "in-reply-to=%3C1@x%3E",
            "send=1",
            "x",
        ] {
            let href = format!("mailto:ada@x.example?{extra}");
            assert!(link(&href) == plain, "{extra}");
        }
    }

    #[test]
    fn a_line_break_can_not_add_a_header() {
        let link = link(
            "mailto:a@x.example%0D%0ABcc:b@x.example?subject=Hi%0D%0ABcc:%20c@x.example%00%E2%80%AE",
        );
        assert!(link.to.is_empty() && link.bcc.is_empty());
        assert!(link.has_unusable_recipient);
        assert_eq!(link.subject, "Hi Bcc: c@x.example");
    }

    #[test]
    fn what_is_no_address_is_reported() {
        let link = link("mailto:ada@x.example,bob");
        assert_eq!(link.to, ["ada@x.example"]);
        assert!(link.has_unusable_recipient);
    }

    #[test]
    fn other_and_endless_links_are_refused() {
        let long = format!("mailto:?body={}", "a".repeat(MAX_LINK_BYTES));
        let many = format!("mailto:{}", "a@x.example,".repeat(MAX_RECIPIENTS + 1));
        for href in ["https://x.example", "ada@x.example", "", &long, &many] {
            assert!(MailLink::parse(href).is_none());
        }
        assert!(is_mail_link("mailto:ada@x.example"));
        assert!(!is_mail_link("https://x.example/mailto:"));
    }
}
