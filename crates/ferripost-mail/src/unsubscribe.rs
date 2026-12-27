//! How a newsletter can be left, read from its `List-Unsubscribe` header
//! (RFC 2369), and the one request that does it without a website (RFC 8058).
//!
//! The header comes from the sender, so nothing here runs on its own: the
//! user confirms first and sees the host or address that gets the message.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AppError, EmailAddress, LinkRisk, link_risks};
use percent_encoding::percent_decode_str;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(20);
/// What a list expects when it names no subject or text of its own.
const DEFAULT_WORD: &str = "unsubscribe";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsubscribeRoute {
    /// One request to this address is enough (RFC 8058).
    OneClick(Url),
    Mail(UnsubscribeMail),
    /// A website where the user finishes it.
    Page(Url),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsubscribeMail {
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// The ways to leave a newsletter, the simplest one first. `one_click` says
/// whether the mail also has a `List-Unsubscribe-Post` header.
pub fn unsubscribe_routes(header: &str, one_click: bool) -> Vec<UnsubscribeRoute> {
    let mut mails = Vec::new();
    let mut pages = Vec::new();
    for entry in entries(&decoded(header)) {
        let Ok(url) = Url::parse(&entry) else {
            continue;
        };
        match url.scheme() {
            "mailto" => mails.extend(mail_of(&url).map(UnsubscribeRoute::Mail)),
            "https" | "http" if is_public_site(&url) => pages.push(url),
            _ => {}
        }
    }
    let request = pages
        .iter()
        .find(|url| one_click && url.scheme() == "https");
    let request = request.cloned().map(UnsubscribeRoute::OneClick);
    let pages = pages.into_iter().map(UnsubscribeRoute::Page);
    request.into_iter().chain(mails).chain(pages).collect()
}

/// Long headers arrive folded or as encoded words. The parser undoes both for
/// a subject, so the value is read as one.
fn decoded(header: &str) -> String {
    let as_subject = format!("Subject: {header}\r\n\r\n");
    mail_parser::MessageParser::default()
        .parse(as_subject.as_bytes())
        .and_then(|message| message.subject().map(str::to_owned))
        .unwrap_or_default()
}

/// The addresses between `<` and `>`. Some senders forget the brackets. An
/// address without its end was cut off when it was stored, so it is left out.
fn entries(header: &str) -> Vec<String> {
    if !header.contains('<') {
        return vec![header.trim().to_owned()];
    }
    header
        .split('<')
        .skip(1)
        .filter_map(|part| Some(part.split_once('>')?.0))
        .map(|entry| entry.split_whitespace().collect())
        .collect()
}

/// Not a device in the home network and not a disguised address.
fn is_public_site(url: &Url) -> bool {
    let risks = link_risks(url.as_str());
    url.domain().is_some_and(|host| host.contains('.'))
        && !risks.contains(&LinkRisk::Credentials)
        && !risks.contains(&LinkRisk::IpAddress)
}

/// Takes the one recipient, the subject and the text from a `mailto:` address.
/// Anything else it asks for, such as more recipients, is left out.
fn mail_of(url: &Url) -> Option<UnsubscribeMail> {
    let decode = |text: &str| {
        percent_decode_str(text)
            .decode_utf8()
            .ok()
            .map(String::from)
    };
    let to = EmailAddress::parse(&decode(url.path())?).ok()?;
    let field = |name: &str| {
        let fields = url.query()?.split('&');
        let value = fields
            .filter_map(|field| field.split_once('='))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))?
            .1;
        decode(value).filter(|value| !value.trim().is_empty())
    };
    let subject = field("subject").unwrap_or_else(|| DEFAULT_WORD.to_owned());
    // A line break would start another header.
    if subject.contains(char::is_control) {
        return None;
    }
    Some(UnsubscribeMail {
        to: to.as_str().to_owned(),
        subject,
        text: field("body").unwrap_or_else(|| DEFAULT_WORD.to_owned()),
    })
}

/// Sends the request of RFC 8058. It carries nothing but the address from the
/// mail, no cookies, and is never repeated or sent on to another address. A
/// name that leads into the user's own network is refused.
/// Must be called on the Tokio runtime.
pub async fn unsubscribe_with_one_click(url: &Url) -> Result<(), AppError> {
    if !is_public_site(url) {
        return Err(AppError::PolicyDenied);
    }
    ferripost_core::ensure_hybrid_tls_provider()?;
    let client = reqwest::Client::builder()
        .https_only(true)
        // A proxy would look up the name itself, out of reach of the check.
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnly));
    post(url, client).await
}

/// Looks up names, but gives out only addresses on the internet. The
/// connection uses exactly these, so a second answer can't slip in another.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let found: Vec<_> = found.collect();
            if found.is_empty() || !found.iter().all(|address| is_public(address.ip())) {
                return Err("the name leads into a private network".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Whether an address belongs to the internet, not to this device, the home or
/// company network, or a range with another purpose (IANA registries).
fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    !matches!(
        address.octets(),
        [0 | 10 | 127 | 224.., ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    match address.segments() {
        // NAT64: networks without IPv4 reach it through these.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            is_public_v4(Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)))
        }
        // Tunnels that carry an IPv4 address, protocols, documentation.
        [0x2002, ..] | [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x3fff, 0..=0xfff, ..] => false,
        // Everything else on the internet starts with these three bits.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

async fn post(url: &Url, client: reqwest::ClientBuilder) -> Result<(), AppError> {
    let response = client
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent("Ferripost")
        .build()
        .map_err(|_| AppError::Unavailable)?
        .post(url.clone())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("List-Unsubscribe=One-Click")
        .send()
        .await
        .map_err(|_| AppError::Unavailable)?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(AppError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn url(text: &str) -> Url {
        Url::parse(text).expect("url")
    }

    fn mail(to: &str, subject: &str, text: &str) -> UnsubscribeRoute {
        UnsubscribeRoute::Mail(UnsubscribeMail {
            to: to.to_owned(),
            subject: subject.to_owned(),
            text: text.to_owned(),
        })
    }

    #[test]
    fn the_simplest_way_comes_first() {
        let header = "<mailto:leave@news.example?subject=out>, <https://news.example/u?id=1>";
        let page = url("https://news.example/u?id=1");
        let by_mail = mail("leave@news.example", "out", "unsubscribe");
        assert_eq!(
            unsubscribe_routes(header, true),
            [
                UnsubscribeRoute::OneClick(page.clone()),
                by_mail.clone(),
                UnsubscribeRoute::Page(page.clone()),
            ]
        );
        assert_eq!(
            unsubscribe_routes(header, false),
            [by_mail, UnsubscribeRoute::Page(page)]
        );
    }

    #[test]
    fn a_request_never_goes_out_unencrypted() {
        let header = "<http://news.example/u>";
        assert_eq!(
            unsubscribe_routes(header, true),
            [UnsubscribeRoute::Page(url("http://news.example/u"))]
        );
    }

    #[test]
    fn folded_encoded_and_bare_headers_are_read() {
        let page = [UnsubscribeRoute::Page(url("https://news.example/u?id=1"))];
        for header in [
            "<https://news.example/\r\n u?id=1>",
            "(Leave) <https://news.example/u?id=1> (thanks)",
            "https://news.example/u?id=1",
            "=?us-ascii?Q?=3Chttps=3A=2F=2Fnews=2Eexample=2F?=\r\n =?us-ascii?Q?u=3Fid=3D1=3E?=",
        ] {
            assert_eq!(unsubscribe_routes(header, false), page, "{header}");
        }
    }

    #[test]
    fn subject_and_text_keep_their_signs() {
        let header = "<mailto:u-anna=x.example+7@news.example?SUBJECT=a+b%20c%3D&body=line%0Atwo>";
        assert_eq!(
            unsubscribe_routes(header, false),
            [mail(
                "u-anna=x.example+7@news.example",
                "a+b c=",
                "line\ntwo"
            )]
        );
    }

    #[test]
    fn a_mail_goes_to_one_address_and_has_no_other_headers() {
        let header = "<mailto:u@news.example?cc=a@x.example&bcc=b@x.example&to=c@x.example>";
        assert_eq!(
            unsubscribe_routes(header, false),
            [mail("u@news.example", "unsubscribe", "unsubscribe")]
        );
        for header in [
            "<mailto:a@x.example,b@x.example>",
            "<mailto:a@x.example%0D%0ABcc:b@x.example>",
            "<mailto:a@x.example?subject=x%0D%0ABcc:%20b@x.example>",
            "<mailto:?to=a@x.example>",
        ] {
            assert_eq!(unsubscribe_routes(header, true), [], "{header}");
        }
    }

    #[test]
    fn unusable_addresses_are_left_out() {
        for header in [
            "",
            "<>",
            "nonsense",
            "<javascript:alert(1)>",
            "<file:///etc/passwd>",
            "<ftp://news.example/u>",
            "<https://localhost/u>",
            "<https://router/u>",
            "<https://192.168.0.1/u>",
            "<https://0x7f000001/u>",
            "<https://[::1]/u>",
            "<https://bank.example@news.example/u>",
            // Cut off when it was stored.
            "<https://news.example/u?token=abc",
        ] {
            assert_eq!(unsubscribe_routes(header, true), [], "{header}");
        }
    }

    /// Answers one request and returns it.
    async fn serve(answer: &'static str) -> (Url, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listen");
        let port = listener.local_addr().expect("address").port();
        let request = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("connection");
            let mut request = String::new();
            while !request.ends_with("One-Click") {
                let mut part = [0; 1024];
                let read = stream.read(&mut part).await.expect("request");
                assert_ne!(read, 0, "cut off: {request}");
                request += std::str::from_utf8(&part[..read]).expect("text");
            }
            stream.write_all(answer.as_bytes()).await.expect("answer");
            request
        });
        (url(&format!("http://127.0.0.1:{port}/u?id=1")), request)
    }

    #[tokio::test]
    async fn the_request_says_one_click_and_nothing_about_the_user() {
        ferripost_core::ensure_hybrid_tls_provider().expect("tls");
        let (url, request) = serve("HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\n\r\n").await;
        post(&url, reqwest::Client::builder().no_proxy())
            .await
            .expect("accepted");
        let request = request.await.expect("request").to_lowercase();
        assert!(
            request.starts_with("post /u?id=1 http/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("content-type: application/x-www-form-urlencoded\r\n"));
        assert!(request.ends_with("\r\n\r\nlist-unsubscribe=one-click"));
        assert!(!request.contains("cookie") && !request.contains("referer"));
    }

    #[test]
    fn only_addresses_on_the_internet_are_public() {
        for address in [
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "64:ff9b::101:101",
        ] {
            assert!(is_public(address.parse().expect("address")), "{address}");
        }
        for address in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.251",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:192.168.1.1",
            "::ffff:1.1.1.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "2001:db8::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(address.parse().expect("address")), "{address}");
        }
    }

    #[tokio::test]
    async fn a_name_that_leads_to_this_device_is_refused() {
        ferripost_core::ensure_hybrid_tls_provider().expect("tls");
        let (address, request) = serve("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        let port = address.port().expect("port");
        // Every system knows this name without asking a server.
        let named = url(&format!("http://localhost:{port}/u"));
        let client = || reqwest::Client::builder().no_proxy();
        let sent = post(&named, client().dns_resolver(Arc::new(PublicOnly))).await;
        assert!(sent.is_err());
        assert!(!request.is_finished());
        // Without the check it would have arrived.
        post(&named, client()).await.expect("accepted");
    }

    #[tokio::test]
    async fn a_redirect_or_an_error_does_not_count_as_unsubscribed() {
        ferripost_core::ensure_hybrid_tls_provider().expect("tls");
        for answer in [
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/\r\ncontent-length: 0\r\n\r\n",
            "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n",
        ] {
            let (url, _request) = serve(answer).await;
            let sent = post(&url, reqwest::Client::builder().no_proxy()).await;
            assert!(sent.is_err(), "{answer}");
        }
        // An unencrypted address is refused before anything is sent.
        let refused = unsubscribe_with_one_click(&url("http://127.0.0.1:1/")).await;
        assert!(refused.is_err());
    }
}
