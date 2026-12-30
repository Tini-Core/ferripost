//! Mail providers whose domain says nothing about where somebody works.

use super::registrable_domain;

const FREEMAIL: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "yahoo.com",
    "yahoo.de",
    "icloud.com",
    "me.com",
    "mac.com",
    "aol.com",
    "gmx.de",
    "gmx.net",
    "gmx.at",
    "web.de",
    "email.de",
    "t-online.de",
    "online.de",
    "mail.ru",
    "yandex.ru",
    "proton.me",
    "pm.me",
    "protonmail.com",
    "gmx.ch",
    "gmx.com",
    "mail.com",
    "email.com",
    "ymail.com",
    "outlook.de",
    "hotmail.de",
    "live.de",
    "msn.com",
    "yahoo.co.uk",
    "yahoo.fr",
    "freenet.de",
    "arcor.de",
    "posteo.de",
    "posteo.net",
    "mailbox.org",
    "tutanota.com",
    "tuta.com",
    "tuta.io",
    "fastmail.com",
    "bluewin.ch",
    "zoho.com",
    "yandex.com",
    "qq.com",
    "163.com",
];

/// Whether anybody can get an address at this provider.
pub fn is_freemail(host: &str) -> bool {
    registrable_domain(host).is_some_and(|site| FREEMAIL.contains(&site.as_str()))
}

/// The providers themselves, to recognise a mistyped one.
pub fn freemail_domains() -> impl Iterator<Item = &'static str> {
    FREEMAIL.iter().copied()
}
