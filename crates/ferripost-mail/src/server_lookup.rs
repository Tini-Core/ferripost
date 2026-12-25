//! Finds the mail servers behind a mail address, so that nobody has to type
//! them.
//!
//! The steps go from the best source to the last resort:
//!
//! 1. the settings file of the mail domain (Thunderbird's autoconfig format,
//!    draft-ietf-mailmaint-autoconfig; mailcow and others publish it),
//! 2. the DNS records of the domain (RFC 6186, RFC 8314),
//! 3. Thunderbird's public directory, which only learns the domain,
//! 4. the same two questions for the company that receives the domain's mail,
//! 5. the usual server names, if a mail server answers there.
//!
//! No step sends a password, and every server must offer TLS. Exchange's
//! Autodiscover is left out because most servers answer it only after a
//! sign-in, and the password must not go to a guessed address.

use std::time::Duration;

use ferripost_core::{EmailAddress, MAIL_DIRECTORY_HOST, is_loopback_host, registrable_domain};

mod network;
mod settings_file;

pub use network::LiveNetwork;
use settings_file::parse_settings_file;

/// All steps together.
const TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailServer {
    pub host: String,
    pub port: u16,
}

/// Where an account reads and sends mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailServers {
    pub imap: MailServer,
    pub smtp: MailServer,
    /// Set when only the unsigned DNS names a server outside of the mail
    /// domain. The user has to know this domain before the password goes there.
    pub check_domain: Option<String>,
}

impl MailServers {
    /// Found through the DNS, which somebody on the way can change.
    fn found_by_dns(mut self, domain: &str) -> Self {
        let own = registrable_domain(domain);
        self.check_domain = [&self.imap.host, &self.smtp.host]
            .into_iter()
            .map(|host| registrable_domain(host).unwrap_or_else(|| host.clone()))
            .find(|site| Some(site) != own.as_ref());
        self
    }
}

/// The questions to the network, replaceable for tests.
pub trait Network: Sync {
    /// A small file over HTTPS.
    fn file(&self, url: &str) -> impl Future<Output = Option<String>> + Send;
    /// The servers for a service, best first. The host is empty when the
    /// domain says that it does not offer the service.
    fn services(&self, name: &str) -> impl Future<Output = Vec<MailServer>> + Send;
    /// The host that receives the mail of a domain.
    fn mail_exchanger(&self, domain: &str) -> impl Future<Output = Option<String>> + Send;
    /// Whether a mail server with a valid certificate greets there.
    fn greets(&self, server: &MailServer) -> impl Future<Output = bool> + Send;
}

/// Looks for the servers of `address`. `directory` allows the question to
/// Thunderbird's directory.
pub async fn find_mail_servers(
    address: &str,
    directory: bool,
    network: &impl Network,
) -> Option<MailServers> {
    let address = EmailAddress::parse(address.trim()).ok()?;
    let (_, domain) = address.as_str().rsplit_once('@')?;
    let domain = server_name(domain)?;
    tokio::time::timeout(
        TIMEOUT,
        search(address.as_str(), &domain, directory, network),
    )
    .await
    .ok()
    .flatten()
}

async fn search(
    address: &str,
    domain: &str,
    directory: bool,
    network: &impl Network,
) -> Option<MailServers> {
    let (own, announced, exchanger) = tokio::join!(
        own_settings(address, domain, network),
        announced(domain, network),
        network.mail_exchanger(domain),
    );
    if let Some(found) = own.or(announced) {
        return Some(found);
    }
    if directory && let Some(found) = in_directory(domain, network).await {
        return Some(found);
    }
    let exchanger = exchanger.and_then(|host| server_name(&host));
    if let Some(host) = &exchanger
        && let Some(found) = of_exchanger(host, domain, directory, network).await
    {
        return Some(found.found_by_dns(domain));
    }
    usual_names(domain, exchanger, network).await
}

async fn settings_at(url: &str, network: &impl Network) -> Option<MailServers> {
    parse_settings_file(&network.file(url).await?)
}

/// The settings file that the mail domain publishes itself.
async fn own_settings(address: &str, domain: &str, network: &impl Network) -> Option<MailServers> {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("emailaddress", address)
        .finish();
    let subdomain = format!("https://autoconfig.{domain}/mail/config-v1.1.xml?{query}");
    let well_known = format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml");
    let (subdomain, well_known) = tokio::join!(
        settings_at(&subdomain, network),
        settings_at(&well_known, network)
    );
    subdomain.or(well_known)
}

async fn in_directory(domain: &str, network: &impl Network) -> Option<MailServers> {
    settings_at(
        &format!("https://{MAIL_DIRECTORY_HOST}/v1.1/{domain}"),
        network,
    )
    .await
}

/// The servers that the domain announces in the DNS.
async fn announced(domain: &str, network: &impl Network) -> Option<MailServers> {
    let service = |name: &str| {
        let name = format!("_{name}._tcp.{domain}.");
        async move { network.services(&name).await }
    };
    let (imaps, imap, submissions, submission) = tokio::join!(
        service("imaps"),
        service("imap"),
        service("submissions"),
        service("submission"),
    );
    let first = |servers: Vec<MailServer>, usable: fn(u16) -> bool| {
        servers.into_iter().find_map(|server| {
            let host = server_name(&server.host)?;
            usable(server.port).then_some(MailServer { host, ..server })
        })
    };
    let imap = first(imaps, imap_tls).or_else(|| first(imap, imap_starttls))?;
    let smtp = first(submissions, smtp_tls)
        .or_else(|| first(submission, smtp_starttls))
        .unwrap_or_else(|| MailServer {
            host: imap.host.clone(),
            port: 587,
        });
    let servers = MailServers {
        imap,
        smtp,
        check_domain: None,
    };
    Some(servers.found_by_dns(domain))
}

/// The settings of the company that receives the mail of the domain.
async fn of_exchanger(
    host: &str,
    domain: &str,
    directory: bool,
    network: &impl Network,
) -> Option<MailServers> {
    let base = registrable_domain(host)?;
    let parent = host.split_once('.').map(|(_, parent)| parent.to_owned());
    // The more exact name comes first, unless it is the base itself.
    let mut names: Vec<String> = parent
        .filter(|parent| parent.ends_with(&format!(".{base}")))
        .into_iter()
        .collect();
    names.push(base);
    names.retain(|name| name != domain);
    for name in &names {
        let url = format!("https://autoconfig.{name}/mail/config-v1.1.xml");
        if let Some(found) = settings_at(&url, network).await {
            return Some(found);
        }
    }
    if directory {
        for name in &names {
            if let Some(found) = in_directory(name, network).await {
                return Some(found);
            }
        }
    }
    None
}

/// Tries the names that most servers have.
async fn usual_names(
    domain: &str,
    exchanger: Option<String>,
    network: &impl Network,
) -> Option<MailServers> {
    let exchanger = exchanger.as_slice();
    let named = |name: &str| format!("{name}.{domain}");
    let imap_hosts = [&[named("imap"), named("mail")], exchanger].concat();
    let imap = first_greeting(imap_hosts, &[993], network).await?;
    let smtp_hosts = [&[imap.host.clone(), named("smtp")], exchanger].concat();
    let smtp = first_greeting(smtp_hosts, &[465, 587], network).await?;
    let servers = MailServers {
        imap,
        smtp,
        check_domain: None,
    };
    Some(servers.found_by_dns(domain))
}

async fn first_greeting(
    hosts: Vec<String>,
    ports: &[u16],
    network: &impl Network,
) -> Option<MailServer> {
    for host in hosts {
        for &port in ports {
            let server = MailServer {
                host: host.clone(),
                port,
            };
            if network.greets(&server).await {
                return Some(server);
            }
        }
    }
    None
}

// The connection chooses between TLS and STARTTLS by the port alone, so a
// server only counts when its port leads to the encryption it offers.

fn imap_tls(port: u16) -> bool {
    port != 0 && port != 143
}

fn imap_starttls(port: u16) -> bool {
    port == 143
}

fn smtp_tls(port: u16) -> bool {
    port == 465
}

fn smtp_starttls(port: u16) -> bool {
    port != 0 && port != 465
}

/// A public host name in its ASCII form. Addresses in numbers and this
/// computer are never what a mail provider means.
fn server_name(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('.');
    let url::Host::Domain(host) = url::Host::parse(name).ok()? else {
        return None;
    };
    let labels_fit = host.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    });
    (host.contains('.') && labels_fit && !is_loopback_host(&host)).then_some(host)
}

#[cfg(test)]
mod tests;
