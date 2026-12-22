//! What the technical headers of a mail tell about its delivery (ref:
//! `getMessageHeaderDetails`). For display only: decisions that need a
//! verified sender use [`super::is_sender_domain_verified`].

use super::headers::{
    HeaderField, domain_from_address, parse_auth_results, parse_header_fields, received_checks,
    tokenize_auth_results,
};

/// The headers of a mail, sorted for reading.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryEvidence {
    /// Lowercase result words such as `pass`. `None` if nobody reported one.
    pub spf: Option<String>,
    pub dkim: Option<String>,
    pub dmarc: Option<String>,
    pub mailed_by: Option<String>,
    pub signed_by: Option<String>,
    /// The server that did the checks.
    pub reported_by: Option<String>,
    pub return_path: Option<String>,
    pub delivered_to: Vec<String>,
    /// The servers on the way, newest first.
    pub received: Vec<String>,
    /// Names and values of the spam filter's headers.
    pub spam_headers: Vec<(String, String)>,
}

/// Reads the delivery headers. A cut header block proves nothing, so its check
/// results are left out.
pub fn delivery_evidence(raw_headers: &str, truncated: bool) -> DeliveryEvidence {
    let fields = parse_header_fields(raw_headers);
    let checks = if truncated {
        Default::default()
    } else {
        received_checks(raw_headers)
    };
    // Only the topmost result comes from the user's own server. Lower ones
    // may be part of what the sender wrote.
    let results = first(&fields, "authentication-results")
        .or_else(|| first(&fields, "arc-authentication-results"))
        .unwrap_or_default();
    let (reporter, clauses) = parse_auth_results(&tokenize_auth_results(results).0);
    let prop = |name: &str| clauses.iter().find_map(|clause| clause.prop(name));
    let return_path = first(&fields, "return-path").map(str::to_owned);

    let mut delivered_to: Vec<String> = Vec::new();
    for name in ["delivered-to", "x-original-to"] {
        for value in all(&fields, name) {
            if !value.is_empty() && !delivered_to.iter().any(|known| known == value) {
                delivered_to.push(value.to_owned());
            }
        }
    }
    DeliveryEvidence {
        spf: checks.spf.or_else(|| {
            let word = first(&fields, "received-spf").filter(|_| !truncated)?;
            let word = word.split(|c: char| !c.is_ascii_alphabetic()).next()?;
            (!word.is_empty()).then(|| word.to_ascii_lowercase())
        }),
        dkim: checks.dkim,
        dmarc: checks.dmarc,
        mailed_by: prop("smtp.mailfrom")
            .or(return_path.as_deref())
            .and_then(domain),
        signed_by: prop("header.d")
            .or_else(|| signing_domain(first(&fields, "dkim-signature")?))
            .map(str::to_owned),
        reported_by: reporter.filter(|name| is_host_name(name)),
        return_path,
        delivered_to,
        received: all(&fields, "received").map(str::to_owned).collect(),
        spam_headers: fields
            .iter()
            .filter(|field| {
                ["x-spam-status", "x-spam-score", "x-spam-flag"]
                    .iter()
                    .any(|name| field.name.eq_ignore_ascii_case(name))
            })
            .map(|field| (field.name.clone(), field.value.clone()))
            .collect(),
    }
}

fn all<'a>(fields: &'a [HeaderField], name: &'static str) -> impl Iterator<Item = &'a str> {
    fields
        .iter()
        .filter(move |field| field.name.eq_ignore_ascii_case(name))
        .map(|field| field.value.as_str())
}

fn first<'a>(fields: &'a [HeaderField], name: &'static str) -> Option<&'a str> {
    all(fields, name).next()
}

/// The domain of an address, or a value that is a bare domain already.
fn domain(value: &str) -> Option<String> {
    domain_from_address(value).or_else(|| is_host_name(value).then(|| value.to_ascii_lowercase()))
}

/// `d=` of a DKIM signature.
fn signing_domain(signature: &str) -> Option<&str> {
    signature
        .split(';')
        .find_map(|tag| tag.trim().strip_prefix("d="))
        .map(str::trim)
        .filter(|domain| !domain.is_empty())
}

fn is_host_name(name: &str) -> bool {
    let top = name.rsplit_once('.').map(|(_, top)| top);
    top.is_some_and(|top| top.len() >= 2 && top.chars().all(|c| c.is_ascii_alphabetic()))
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADERS: &str = "Return-Path: <bounce@mail.example>\r\n\
        Delivered-To: me@example.com\r\n\
        X-Original-To: me@example.com\r\n\
        Received: from mail.example by mx.provider.example;\r\n\tMon, 21 Dec 2026 10:00:00 +0100\r\n\
        Received: from laptop by mail.example\r\n\
        Authentication-Results: mx.provider.example (says dkim=fail);\r\n\
        \tspf=softfail smtp.mailfrom=news@bounces.example;\r\n\
        \tdkim=pass header.d=example.org; dmarc=temperror\r\n\
        Authentication-Results: forged.example; dmarc=pass\r\n\
        X-Spam-Score: 0.1\r\n\
        Subject: Hello\r\n";

    #[test]
    fn the_topmost_report_counts() {
        let evidence = delivery_evidence(HEADERS, false);
        assert_eq!(evidence.spf.as_deref(), Some("softfail"));
        assert_eq!(evidence.dkim.as_deref(), Some("pass"));
        assert_eq!(evidence.dmarc.as_deref(), Some("temperror"));
        assert_eq!(evidence.mailed_by.as_deref(), Some("bounces.example"));
        assert_eq!(evidence.signed_by.as_deref(), Some("example.org"));
        assert_eq!(evidence.reported_by.as_deref(), Some("mx.provider.example"));
        assert_eq!(
            evidence.return_path.as_deref(),
            Some("<bounce@mail.example>")
        );
        assert_eq!(evidence.delivered_to, ["me@example.com"]);
        assert_eq!(evidence.received.len(), 2);
        assert!(evidence.received[0].ends_with("Mon, 21 Dec 2026 10:00:00 +0100"));
        assert_eq!(
            evidence.spam_headers,
            [("X-Spam-Score".to_owned(), "0.1".to_owned())]
        );
    }

    #[test]
    fn older_headers_fill_the_gaps() {
        let evidence = delivery_evidence(
            "Return-Path: <a@sender.example>\nReceived-SPF: Pass (ok)\n\
             DKIM-Signature: v=1; a=rsa-sha256; d=signer.example; s=x\n",
            false,
        );
        assert_eq!(evidence.spf.as_deref(), Some("pass"));
        assert_eq!(evidence.dkim, None);
        assert_eq!(evidence.mailed_by.as_deref(), Some("sender.example"));
        assert_eq!(evidence.signed_by.as_deref(), Some("signer.example"));
        assert_eq!(evidence.reported_by, None);
    }

    #[test]
    fn a_cut_header_block_proves_nothing() {
        let evidence = delivery_evidence(HEADERS, true);
        assert_eq!(
            (evidence.spf, evidence.dkim, evidence.dmarc),
            (None, None, None)
        );
        assert_eq!(evidence.received.len(), 2);
    }
}
