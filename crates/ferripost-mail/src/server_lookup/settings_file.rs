//! Thunderbird's `config-v1.1.xml`.

use super::{
    MailServer, MailServers, imap_starttls, imap_tls, server_name, smtp_starttls, smtp_tls,
};

/// The first IMAP and the first SMTP server with encryption. A provider lists
/// them by preference.
pub(super) fn parse_settings_file(xml: &str) -> Option<MailServers> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let provider = document
        .root_element()
        .children()
        .find(|node| node.has_tag_name("emailProvider"))?;
    let first = |tag: &str, kind: &str, tls: fn(u16) -> bool, starttls: fn(u16) -> bool| {
        provider
            .children()
            .filter(|node| node.has_tag_name(tag) && node.attribute("type") == Some(kind))
            .find_map(|node| {
                let text = |name: &str| {
                    let child = node.children().find(|child| child.has_tag_name(name))?;
                    child.text().map(str::trim)
                };
                let port: u16 = text("port")?.parse().ok()?;
                let usable = match text("socketType")? {
                    "SSL" => tls(port),
                    "STARTTLS" => starttls(port),
                    _ => false,
                };
                let host = server_name(text("hostname")?)?;
                usable.then_some(MailServer { host, port })
            })
    };
    Some(MailServers {
        imap: first("incomingServer", "imap", imap_tls, imap_starttls)?,
        smtp: first("outgoingServer", "smtp", smtp_tls, smtp_starttls)?,
        check_domain: None,
    })
}
