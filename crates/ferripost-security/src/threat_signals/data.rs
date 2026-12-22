//! Word lists and patterns of the local spam and phishing rules.
use regex::{Regex, RegexBuilder};
use std::sync::LazyLock;

pub(super) const MAX_TEXT_SCAN: usize = 20_000;
pub(super) const MAX_HTML_SCAN: usize = 400_000;

/// The first `max` bytes of `text`, cut at a character boundary.
pub(super) fn cap(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Brands that are often spoofed and their real (base) domains.
pub(super) const BRANDS: &[(&str, &[&str])] = &[
    ("paypal", &["paypal.com", "paypal.de", "paypal.me"]),
    ("apple", &["apple.com", "icloud.com", "me.com"]),
    ("icloud", &["icloud.com", "apple.com"]),
    (
        "microsoft",
        &[
            "microsoft.com",
            "outlook.com",
            "live.com",
            "office.com",
            "hotmail.com",
        ],
    ),
    (
        "outlook",
        &["outlook.com", "microsoft.com", "live.com", "office.com"],
    ),
    (
        "office365",
        &["office.com", "microsoft.com", "office365.com"],
    ),
    (
        "google",
        &["google.com", "gmail.com", "google.de", "youtube.com"],
    ),
    ("gmail", &["gmail.com", "google.com"]),
    (
        "amazon",
        &[
            "amazon.com",
            "amazon.de",
            "amazon.co.uk",
            "amazon.fr",
            "amazon.it",
            "amazon.es",
        ],
    ),
    ("netflix", &["netflix.com"]),
    (
        "facebook",
        &["facebook.com", "facebookmail.com", "meta.com"],
    ),
    (
        "instagram",
        &["instagram.com", "facebookmail.com", "meta.com"],
    ),
    ("whatsapp", &["whatsapp.com", "meta.com"]),
    ("linkedin", &["linkedin.com"]),
    ("dhl", &["dhl.com", "dhl.de"]),
    ("fedex", &["fedex.com"]),
    ("docusign", &["docusign.com", "docusign.net"]),
    ("dropbox", &["dropbox.com", "dropboxmail.com"]),
    ("ebay", &["ebay.com", "ebay.de"]),
    ("sparkasse", &["sparkasse.de"]),
    ("postbank", &["postbank.de"]),
    ("commerzbank", &["commerzbank.de", "commerzbank.com"]),
    ("coinbase", &["coinbase.com"]),
    ("binance", &["binance.com"]),
    ("adobe", &["adobe.com"]),
    ("telekom", &["telekom.de", "t-online.de"]),
    ("vodafone", &["vodafone.de", "vodafone.com"]),
    ("volksbank", &["volksbank.de", "vr.de"]),
    (
        "raiffeisen",
        &["raiffeisen.de", "raiffeisen.at", "raiffeisen.ch"],
    ),
    ("comdirect", &["comdirect.de"]),
    ("consorsbank", &["consorsbank.de"]),
    ("dkb", &["dkb.de"]),
    ("targobank", &["targobank.de"]),
    ("hypovereinsbank", &["hypovereinsbank.de", "unicredit.de"]),
    ("santander", &["santander.de", "santander.com"]),
    ("postfinance", &["postfinance.ch"]),
    ("revolut", &["revolut.com"]),
    ("klarna", &["klarna.com", "klarna.de"]),
    ("visa", &["visa.com", "visa.de"]),
    ("mastercard", &["mastercard.com", "mastercard.de"]),
    ("americanexpress", &["americanexpress.com", "aexp.com"]),
    ("dpd", &["dpd.de", "dpd.com"]),
    (
        "hermes",
        &["myhermes.de", "hermesworld.com", "hermes-europe.eu"],
    ),
    ("gls", &["gls-group.eu", "gls-group.com", "gls-pakete.de"]),
    ("ups", &["ups.com"]),
    ("usps", &["usps.com"]),
    ("elster", &["elster.de"]),
    ("irs", &["irs.gov"]),
    ("spotify", &["spotify.com"]),
    ("zoom", &["zoom.us", "zoom.com"]),
    ("wetransfer", &["wetransfer.com"]),
    ("airbnb", &["airbnb.com", "airbnb.de"]),
    ("zalando", &["zalando.de", "zalando.com"]),
    ("ionos", &["ionos.de", "ionos.com"]),
    ("strato", &["strato.de"]),
];

/// Free mail providers: a bank or service never writes from here.
pub(super) const FREEMAIL: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "yahoo.com",
    "yahoo.de",
    "icloud.com",
    "me.com",
    "aol.com",
    "gmx.de",
    "gmx.net",
    "gmx.at",
    "web.de",
    "t-online.de",
    "mail.ru",
    "yandex.ru",
    "proton.me",
    "protonmail.com",
    "gmx.ch",
    "gmx.com",
    "mail.com",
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
    "tuta.io",
    "zoho.com",
    "yandex.com",
    "qq.com",
    "163.com",
];

/// URL shorteners that hide the link target.
pub(super) const SHORTENERS: &[&str] = &[
    "bit.ly",
    "tinyurl.com",
    "goo.gl",
    "ow.ly",
    "is.gd",
    "buff.ly",
    "cutt.ly",
    "rebrand.ly",
    "shorturl.at",
    "rb.gy",
    "tiny.cc",
    "t.ly",
    "v.gd",
    "s.id",
    "shorte.st",
    "adf.ly",
    "qrco.de",
    "bit.do",
    "tr.im",
    "clck.ru",
    "urlz.fr",
    "cutt.us",
];

fn pattern(source: &str) -> Regex {
    RegexBuilder::new(source)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
}

fn patterns(sources: &[&str]) -> Vec<Regex> {
    sources.iter().map(|source| pattern(source)).collect()
}

/// Pressure phrases, German and English on purpose: they match mail content.
pub(super) static URGENCY_PHRASES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"verify your (?:account|identity|email)",
        r"confirm your (?:account|identity|details|payment)",
        r"account (?:has been |will be |is )?(?:suspended|locked|limited|disabled|closed)",
        r"unusual (?:sign[- ]?in )?activity",
        r"password (?:will )?expire",
        r"update your (?:payment|billing)",
        r"within 24 hours",
        r"bestätigen sie (?:ihr(?:e|en)?|jetzt) (?:konto|identität|daten|zahlung)",
        r"(?:konto|zugang|karte) (?:wurde |wird )?(?:gesperrt|eingeschränkt|deaktiviert)",
        r"(?:ungewöhnliche|verdächtige) (?:anmelde)?aktivität",
        r"passwort läuft (?:bald )?ab",
        r"(?:zahlungs|konto)(?:informationen|daten) (?:aktualisieren|bestätigen|verifizieren)",
        r"innerhalb von (?:24|48) stunden",
        r"letzte mahnung",
    ])
});

/// Typical spam phrases.
pub(super) static SPAM_PHRASES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"\b(?:viagra|cialis|levitra)\b",
        r"\bcasino\b",
        r"\b(?:lottery|lotto)\b",
        r"\byou(?:'ve| have)? won\b",
        r"\bsie haben (?:\w+ )?gewonnen\b",
        r"\bjackpot\b",
        r"\b(?:bitcoin|crypto(?:currency)?|krypto)\b.{0,40}\b(?:profit|investment|invest|rendite|gewinn)",
        r"\bmake money (?:fast|online|from home)\b",
        r"\b100\s?% (?:free|kostenlos|gratis)\b",
        r"\brisk[- ]free\b",
        r"\bno credit check\b",
        r"\b(?:hot )?singles in (?:your|ihrer) (?:area|nähe)\b",
        r"\b(?:inheritance|erbschaft|beneficiary|begünstigter)\b",
        r"\b\d+(?:[.,]\d+)? million (?:dollars|usd|euro)\b|\bmillionen (?:euro|dollar)\b",
        r"\b(?:dear friend|lieber freund)\b",
        r"\b(?:act now|jetzt handeln)\b",
        r"\blimited[- ]time offer\b",
        r"\b(?:weight loss|abnehmen ohne)\b",
        r"\bwire transfer\b|\bwestern union\b|\bmoneygram\b",
    ])
});

/// Requests for credentials, payment data or a small fee. Only phrased as a
/// request: invoices mention IBANs all the time.
pub(super) static SENSITIVE_REQUEST_PHRASES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"\b(?:senden|schicken|übermitteln|bestätigen|nennen|geben) sie (?:uns )?(?:bitte )?(?:hier )?ihre (?:bankdaten|kontodaten|bankverbindung|kreditkarten(?:daten|nummer)|kartendaten|zugangsdaten|anmeldedaten|kennwort|passwort|pin|tan)\b",
        r"\b(?:zahlen|begleichen|überweisen) sie (?:die|eine|den) (?:\p{L}+ )?(?:zollgebühr|nachgebühr|bearbeitungsgebühr|zustellgebühr|gebühr)\b",
        r"\b(?:send|provide|confirm|enter|update|verify) (?:us )?(?:with )?your (?:bank (?:details|account(?: details)?)|(?:credit )?card (?:number|details)|login (?:details|credentials)|password|pin)\b",
        r"\bpay (?:the|a) (?:small )?(?:customs|delivery|shipping|redelivery|release|handling) fee\b",
    ])
});

/// Executive titles that CEO fraud puts into the display name.
pub(super) static EXECUTIVE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b(?:ceo|cfo|coo|geschäftsführer(?:in)?|vorstand|vorstandsvorsitzende[rn]?|managing director|president|präsident(?:in)?)\b",
    )
});

/// CEO fraud: a confidential payment or transfer.
pub(super) static CONFIDENTIAL_PAYMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b(?:(?:überweisung|wire transfer|bank transfer|zahlung|payment)[\s\S]{0,120}(?:vertraulich|confidential|diskret|discreet)|(?:vertraulich|confidential|diskret|discreet)[\s\S]{0,120}(?:überweisung|wire transfer|bank transfer|zahlung|payment))\b",
    )
});

/// Programs, scripts and disk images.
pub(super) static DANGEROUS_EXT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\.(?:exe|scr|com|pif|bat|cmd|vbs|vbe|js|jse|wsf|wsh|hta|msi|msp|jar|lnk|ps1|reg|cpl|iso|img|vhdx?|apk|xll|appx|msix)$",
    )
});

/// Office files with macros.
pub(super) static MACRO_EXT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\.(?:docm|dotm|xlsm|xltm|xlam|pptm|potm|ppam)$"));

/// Pages and drawings that open in a browser.
pub(super) static HTML_EXT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\.(?:html?|shtml|xhtml|svg|mht)$"));

/// A harmless extension in front of the real one.
pub(super) static DOUBLE_EXT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\.(?:pdf|docx?|xlsx?|pptx?|jpe?g|png|gif|txt|rtf|zip|csv)\s*\.(?:[a-z0-9]{2,5})$")
});
