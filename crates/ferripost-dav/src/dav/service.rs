//! Finds the calendar or address book service behind what the user typed: a
//! server address, a domain or a mail address (RFC 6764).
//!
//! The password only goes to the host that the address names, and to hosts of
//! the same registered domain that this server points to.

use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::RData;
use url::Url;

use zeroize::Zeroizing;

use super::client::{DavClientOptions, DavCredentials, DavError, DavHttpClient};
use super::discovery::{collection_url, looks_like_bare_domain, looks_like_email};
use super::url::{ApprovedOrigin, is_related_host, parse_server_input};
use super::xml::{DavResponse, ns};

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// `.well-known` addresses often move twice: to the host, then to the path.
const MAX_MOVES: usize = 3;

const PRINCIPAL: &str = "<d:propfind xmlns:d=\"DAV:\" \
    xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:card=\"urn:ietf:params:xml:ns:carddav\">\
    <d:prop><d:current-user-principal/><d:resourcetype/><c:calendar-home-set/>\
    <c:calendar-user-address-set/><c:schedule-outbox-URL/><card:addressbook-home-set/>\
    </d:prop></d:propfind>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DavService {
    Calendars,
    AddressBooks,
}

impl DavService {
    fn name(self) -> &'static str {
        match self {
            Self::Calendars => "caldav",
            Self::AddressBooks => "carddav",
        }
    }

    fn home_property(self) -> (&'static str, &'static str) {
        match self {
            Self::Calendars => (ns::CALDAV, "calendar-home-set"),
            Self::AddressBooks => (ns::CARDDAV, "addressbook-home-set"),
        }
    }

    /// Servers that cannot be guessed from the mail domain.
    pub fn known_server(self, domain: &str) -> Option<&'static str> {
        let (calendars, books) = match domain {
            "mailbox.org" => ("https://dav.mailbox.org/", "https://dav.mailbox.org/"),
            "fastmail.com" | "fastmail.fm" => (
                "https://caldav.fastmail.com/dav/",
                "https://carddav.fastmail.com/dav/",
            ),
            "posteo.de" | "posteo.net" => ("https://posteo.de:8443/", "https://posteo.de:8843/"),
            "icloud.com" | "me.com" | "mac.com" => {
                ("https://caldav.icloud.com/", "https://contacts.icloud.com/")
            }
            _ => return None,
        };
        Some(match self {
            Self::Calendars => calendars,
            Self::AddressBooks => books,
        })
    }
}

/// Where a server keeps the user's calendars or address books.
#[derive(Debug, Clone)]
pub struct DavLocation {
    pub server: String,
    pub principal: Option<String>,
    pub home: String,
    /// Takes questions about the free time of others.
    pub schedule_outbox: Option<String>,
    /// The user's own addresses as the server knows them.
    pub addresses: Vec<String>,
}

/// The sign-in of a calendar account.
#[derive(Clone, Copy)]
pub enum SignIn<'a> {
    Password {
        username: &'a str,
        password: &'a str,
    },
    /// An OAuth access token.
    Token(&'a str),
}

impl SignIn<'_> {
    /// Options that send the secret to the host of `url` only.
    fn options(self, url: &str) -> Result<DavClientOptions, DavError> {
        let credentials = match self {
            Self::Password { username, password } => {
                DavCredentials::new(username.to_owned(), password.to_owned())
            }
            Self::Token(token) => DavCredentials::Token(Zeroizing::new(token.to_owned())),
        };
        DavClientOptions::signed_in(credentials, url)
    }

    /// A client that sends the secret to the host of `url` only.
    pub fn client(self, url: &str) -> Result<DavHttpClient, DavError> {
        DavHttpClient::new(self.options(url)?)
    }
}

/// Tries the likely addresses in turn. `open` looks at what is there and
/// returns `None` when the search has to go on.
pub async fn find_service<T>(
    service: DavService,
    input: &str,
    hint: Option<&str>,
    sign_in: SignIn<'_>,
    open: impl AsyncFn(DavLocation, DavHttpClient) -> Result<Option<T>, DavError>,
) -> Result<T, DavError> {
    let mut unreachable = None;
    for candidate in candidates(service, input, hint).await? {
        let found = async {
            let location = locate(service, &candidate, sign_in).await?;
            let Some(location) = location else {
                return Ok(None);
            };
            let client = sign_in.client(&location.home)?;
            open(location, client).await
        };
        match found.await {
            Ok(Some(found)) => return Ok(found),
            Ok(None) => {}
            Err(error @ DavError::Auth) => return Err(error),
            Err(error @ (DavError::Transport(_) | DavError::Timeout)) => {
                unreachable = Some(error);
            }
            Err(error @ DavError::MovedElsewhere(_)) => unreachable = Some(error),
            Err(_) => {}
        }
    }
    Err(unreachable.unwrap_or(DavError::NoService))
}

async fn locate(
    service: DavService,
    start: &str,
    sign_in: SignIn<'_>,
) -> Result<Option<DavLocation>, DavError> {
    let Some((server, first)) = ask(start, sign_in).await? else {
        return Ok(None);
    };
    let related = |url: Option<String>| -> Option<String> {
        let url = url?;
        is_related_host(&server, &Url::parse(&url).ok()?)
            .then(|| collection_url(&url))
            .flatten()
    };
    let principal = related(first.ok_prop_url(ns::DAV, "current-user-principal", server.as_str()))
        .or_else(|| {
            let kind = first.ok_prop(ns::DAV, "resourcetype")?;
            let is_principal = kind.child_names().any(|name| name == "principal");
            related(is_principal.then(|| first.url.clone()))
        });
    let details = match &principal {
        Some(principal) => ask(principal, sign_in).await.ok().flatten(),
        None => None,
    };
    let answers: Vec<_> = details.iter().map(|(base, r)| (base, r)).collect();
    let answers = answers.into_iter().chain([(&server, &first)]);
    let address = |(space, name)| {
        answers
            .clone()
            .find_map(|(base, r)| related(r.ok_prop_url(space, name, base.as_str())))
    };
    let home = address(service.home_property())
        // The address could itself be the place with the calendars.
        .or_else(|| collection_url(&first.url))
        .ok_or(DavError::NoService)?;
    let addresses = answers
        .clone()
        .filter_map(|(_, r)| r.ok_prop(ns::CALDAV, "calendar-user-address-set"))
        .flat_map(|node| node.children_named(ns::DAV, "href"))
        .filter_map(|href| href.text_trimmed())
        .filter_map(crate::calendar::mailto_address)
        .collect();
    Ok(Some(DavLocation {
        schedule_outbox: address((ns::CALDAV, "schedule-outbox-URL")),
        server: server.to_string(),
        principal,
        home,
        addresses,
    }))
}

/// Asks an address who the user is there. The answer comes with the address
/// it was finally found at; `None` when this is no DAV server.
async fn ask(start: &str, sign_in: SignIn<'_>) -> Result<Option<(Url, DavResponse)>, DavError> {
    let mut url = parse_server_input(start)?;
    for _ in 0..MAX_MOVES {
        let mut options = sign_in.options(url.as_str())?;
        options.timeout = TIMEOUT;
        let client = DavHttpClient::new(options)?;
        match client.propfind(url.as_str(), PRINCIPAL, "0").await {
            Ok(answer) => {
                let base = Url::parse(&answer.base_url).unwrap_or(url);
                return Ok(answer.responses.into_iter().next().map(|r| (base, r)));
            }
            Err(DavError::MovedElsewhere(next)) if is_related_host(&url, &next) => url = next,
            Err(DavError::Http { status, .. })
                if [400, 403, 404, 405, 501, 502, 503].contains(&status) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    Err(DavError::TooManyRedirects)
}

/// The addresses to try, best first.
async fn candidates(
    service: DavService,
    input: &str,
    hint: Option<&str>,
) -> Result<Vec<String>, DavError> {
    let input = input.trim();
    let name = service.name();
    let mut out: Vec<String> = hint.map(str::to_owned).into_iter().collect();
    let domain = if looks_like_email(input) {
        input.rsplit_once('@').map(|(_, domain)| domain)
    } else {
        looks_like_bare_domain(input).then_some(input)
    };
    if let Some(domain) = domain {
        let domain = domain.to_ascii_lowercase();
        out.extend(service.known_server(&domain).map(str::to_owned));
        out.push(format!("https://{domain}/.well-known/{name}"));
        out.extend(announced(service, &domain).await);
        out.push(format!("https://{domain}/remote.php/dav/"));
        out.push(format!("https://{domain}/"));
    } else {
        let url = parse_server_input(input)?;
        if url.path() != "/" {
            out.push(url.to_string());
        }
        // Nextcloud, ownCloud and Baïkal without a working `.well-known`.
        for path in [
            &format!("/.well-known/{name}"),
            "/remote.php/dav/",
            "/dav.php/",
            "/",
        ] {
            out.extend(url.join(path).map(String::from));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|address| seen.insert(address.clone()));
    Ok(out)
}

/// The server that the domain announces in the DNS.
async fn announced(service: DavService, domain: &str) -> Option<String> {
    let resolver = TokioResolver::builder_tokio().ok()?.build().ok()?;
    let name = format!("_{}s._tcp.{domain}.", service.name());
    let found = resolver.srv_lookup(name.as_str()).await.ok()?;
    let servers = found
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::SRV(srv) => Some(srv),
            _ => None,
        });
    let best = servers.min_by_key(|srv| (srv.priority, std::cmp::Reverse(srv.weight)))?;
    let (host, port) = (best.target.to_utf8(), best.port);
    let path = resolver
        .txt_lookup(name.as_str())
        .await
        .ok()
        .and_then(|found| {
            let texts = found.answers().iter().map(|record| record.data.to_string());
            texts
                .filter_map(|text| Some(text.trim_matches('"').strip_prefix("path=")?.to_owned()))
                .next()
        });
    announced_url(service, domain, &host, port, path.as_deref())
}

/// The DNS is not signed, so it must not send the password to a foreign host
/// (RFC 6764 §8): only servers inside the domain count.
fn announced_url(
    service: DavService,
    domain: &str,
    host: &str,
    port: u16,
    path: Option<&str>,
) -> Option<String> {
    // Compared as the parsed address has them, because a DNS name can contain
    // signs that end the host in an address.
    let server = Url::parse(&format!("https://{}:{port}", host.trim_end_matches('.'))).ok()?;
    let domain = Url::parse(&format!("https://{domain}")).ok()?;
    let (host, domain) = (server.host_str()?, domain.host_str()?);
    if host != domain && !host.ends_with(&format!(".{domain}")) {
        return None;
    }
    let origin = ApprovedOrigin::of(&server)?;
    // A path such as `//evil.example` names another host.
    let announced = path
        .filter(|path| path.starts_with('/'))
        .and_then(|path| server.join(path).ok())
        .filter(|url| origin.matches(url) && url.username().is_empty() && url.password().is_none());
    announced
        .or_else(|| {
            server
                .join(&format!("/.well-known/{}", service.name()))
                .ok()
        })
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_typed_address_is_tried_before_the_guesses() {
        let list = |input| candidates(DavService::Calendars, input, None);
        assert_eq!(
            list("cloud.example.com:8443/nextcloud")
                .await
                .expect("list"),
            [
                "https://cloud.example.com:8443/nextcloud",
                "https://cloud.example.com:8443/.well-known/caldav",
                "https://cloud.example.com:8443/remote.php/dav/",
                "https://cloud.example.com:8443/dav.php/",
                "https://cloud.example.com:8443/",
            ]
        );
        assert!(list("http://cloud.example.com/dav").await.is_err());
    }

    #[test]
    fn announced_servers_stay_inside_the_domain() {
        let url = |host, port, path| {
            announced_url(DavService::AddressBooks, "example.com", host, port, path)
        };
        assert_eq!(
            url("DAV.example.com.", 443, None).as_deref(),
            Some("https://dav.example.com/.well-known/carddav")
        );
        assert_eq!(
            url("dav.example.com.", 8443, Some("/dav/")).as_deref(),
            Some("https://dav.example.com:8443/dav/")
        );
        assert_eq!(url("dav.badexample.com.", 443, None), None);
        assert_eq!(url("evil.example.net.", 443, None), None);
        // A host that ends early when it is read as an address.
        for host in [
            "evil.example.net/.example.com.",
            "evil.example.net#.example.com.",
            "evil.example.net?.example.com.",
            "evil.example.net\\.example.com.",
        ] {
            assert_eq!(url(host, 443, None), None, "{host}");
        }
    }

    #[test]
    fn an_announced_path_cannot_name_another_host() {
        for path in [
            "//evil.example.net/dav/",
            "/\\evil.example.net/dav/",
            "/\t/evil.example.net/dav/",
            "//dav.example.com:8443/dav/",
            "//user:pw@dav.example.com/dav/",
            "https://evil.example.net/",
        ] {
            assert_eq!(
                announced_url(
                    DavService::Calendars,
                    "example.com",
                    "dav.example.com.",
                    443,
                    Some(path)
                )
                .as_deref(),
                Some("https://dav.example.com/.well-known/caldav"),
                "{path}"
            );
        }
    }
}
