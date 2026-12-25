use std::collections::HashMap;
use std::sync::Mutex;

use super::*;

/// Answers from tables and remembers the files that were asked for.
#[derive(Default)]
struct Fake {
    files: HashMap<String, String>,
    services: HashMap<String, Vec<MailServer>>,
    exchanger: Option<String>,
    greeting: Vec<MailServer>,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    fn file(mut self, url: &str, xml: String) -> Self {
        self.files.insert(url.to_owned(), xml);
        self
    }

    fn service(mut self, name: &str, host: &str, port: u16) -> Self {
        let servers = self.services.entry(name.to_owned()).or_default();
        servers.push(server(host, port));
        self
    }

    fn exchanger(mut self, host: &str) -> Self {
        self.exchanger = Some(host.to_owned());
        self
    }

    fn greeting(mut self, host: &str, port: u16) -> Self {
        self.greeting.push(server(host, port));
        self
    }

    async fn find(&self, address: &str, directory: bool) -> Option<MailServers> {
        find_mail_servers(address, directory, self).await
    }

    fn asked_directory(&self) -> Vec<String> {
        let asked = self.asked.lock().expect("asked");
        let urls = asked.iter().filter(|url| url.contains(MAIL_DIRECTORY_HOST));
        urls.cloned().collect()
    }
}

impl Network for Fake {
    async fn file(&self, url: &str) -> Option<String> {
        self.asked.lock().expect("asked").push(url.to_owned());
        self.files.get(url).cloned()
    }

    async fn services(&self, name: &str) -> Vec<MailServer> {
        self.services.get(name).cloned().unwrap_or_default()
    }

    async fn mail_exchanger(&self, _: &str) -> Option<String> {
        self.exchanger.clone()
    }

    async fn greets(&self, server: &MailServer) -> bool {
        self.greeting.contains(server)
    }
}

fn server(host: &str, port: u16) -> MailServer {
    MailServer {
        host: host.to_owned(),
        port,
    }
}

fn servers(imap: MailServer, smtp: MailServer, check_domain: Option<&str>) -> Option<MailServers> {
    Some(MailServers {
        imap,
        smtp,
        check_domain: check_domain.map(str::to_owned),
    })
}

fn entry(tag: &str, kind: &str, host: &str, port: &str, socket: &str) -> String {
    format!(
        "<{tag} type=\"{kind}\"><hostname>{host}</hostname><port>{port}</port>\
         <socketType>{socket}</socketType><username>%EMAILADDRESS%</username></{tag}>"
    )
}

fn file(entries: &[String]) -> String {
    format!(
        "<?xml version=\"1.0\"?><clientConfig version=\"1.1\"><emailProvider id=\"x\">\
         <domain>example.com</domain>{}</emailProvider></clientConfig>",
        entries.concat()
    )
}

fn simple_file(host: &str) -> String {
    file(&[
        entry("incomingServer", "imap", host, "993", "SSL"),
        entry("outgoingServer", "smtp", host, "465", "SSL"),
    ])
}

#[test]
fn the_settings_file_gives_the_first_encrypted_servers() {
    let xml = file(&[
        entry("incomingServer", "pop3", "pop.example.com", "995", "SSL"),
        entry("incomingServer", "imap", "old.example.com", "143", "plain"),
        // This port would be used without STARTTLS, so it can't be reached.
        entry(
            "incomingServer",
            "imap",
            "odd.example.com",
            "1430",
            "STARTTLS",
        ),
        entry(
            "incomingServer",
            "imap",
            " Mail.Example.com ",
            "143",
            "STARTTLS",
        ),
        entry("outgoingServer", "smtp", "127.0.0.1", "587", "STARTTLS"),
        entry("outgoingServer", "smtp", "localhost", "587", "STARTTLS"),
        entry(
            "outgoingServer",
            "smtp",
            "smtp.example.com",
            "587",
            "STARTTLS",
        ),
    ]);
    assert_eq!(
        parse_settings_file(&xml),
        servers(
            server("mail.example.com", 143),
            server("smtp.example.com", 587),
            None
        )
    );
    for broken in [
        "",
        "<html><body>Not found</body></html>",
        "<!DOCTYPE x [<!ENTITY a \"b\">]><clientConfig/>",
        &file(&[entry(
            "incomingServer",
            "imap",
            "a.example.com",
            "993",
            "SSL",
        )]),
    ] {
        assert_eq!(parse_settings_file(broken), None, "{broken}");
    }
}

#[tokio::test]
async fn the_domain_itself_is_asked_first() {
    let net = Fake::default()
        .file(
            "https://autoconfig.example.com/mail/config-v1.1.xml?emailaddress=lena%2Bx%40example.com",
            simple_file("mail.hoster.example"),
        )
        .service("_imaps._tcp.example.com.", "dns.example.com", 993);
    let found = net.find(" lena+x@example.com ", true).await;
    let mail = server("mail.hoster.example", 993);
    // Signed by the domain's certificate: no warning about the other domain.
    let expected = servers(mail, server("mail.hoster.example", 465), None);
    assert_eq!(found, expected);
    assert!(net.asked_directory().is_empty());

    let net = Fake::default().file(
        "https://example.com/.well-known/autoconfig/mail/config-v1.1.xml",
        simple_file("mail.example.com"),
    );
    assert!(net.find("lena@example.com", false).await.is_some());
}

#[tokio::test]
async fn dns_records_are_used_and_foreign_hosts_need_a_look() {
    let net = Fake::default()
        .service("_imaps._tcp.example.com.", "mail.example.com.", 993)
        .service("_submission._tcp.example.com.", "mail.example.com.", 587);
    let mail = |port| server("mail.example.com", port);
    let expected = servers(mail(993), mail(587), None);
    assert_eq!(net.find("lena@example.com", true).await, expected);
    assert!(net.asked_directory().is_empty());

    let net = Fake::default()
        .service("_imaps._tcp.example.com.", "", 0)
        .service("_imap._tcp.example.com.", "imap.hoster.net", 143)
        .service("_submissions._tcp.example.com.", "smtp.hoster.net", 465);
    let expected = servers(
        server("imap.hoster.net", 143),
        server("smtp.hoster.net", 465),
        Some("hoster.net"),
    );
    assert_eq!(net.find("lena@example.com", true).await, expected);
}

#[tokio::test]
async fn the_directory_only_learns_the_domain_and_only_when_allowed() {
    let url = "https://autoconfig.thunderbird.net/v1.1/example.com";
    let net = Fake::default().file(url, simple_file("mail.example.com"));
    assert_eq!(net.find("lena@example.com", false).await, None);
    assert!(net.asked_directory().is_empty());
    assert!(net.find("lena@example.com", true).await.is_some());
    assert_eq!(net.asked_directory(), [url]);
}

#[tokio::test]
async fn the_mail_exchanger_leads_to_the_hoster() {
    let net = Fake::default().exchanger("mx1.eu.hoster.net.").file(
        "https://autoconfig.hoster.net/mail/config-v1.1.xml",
        simple_file("imap.hoster.net"),
    );
    let expected = servers(
        server("imap.hoster.net", 993),
        server("imap.hoster.net", 465),
        Some("hoster.net"),
    );
    assert_eq!(net.find("lena@example.com", false).await, expected);
    // The address itself stays with the mail domain.
    let asked = net.asked.lock().expect("asked");
    let foreign = asked.iter().filter(|url| url.contains("hoster.net"));
    assert!(foreign.clone().count() > 0);
    assert!(foreign.clone().all(|url| !url.contains("lena")));
}

#[tokio::test]
async fn usual_names_count_when_a_server_greets() {
    let net = Fake::default()
        .greeting("mail.example.com", 993)
        .greeting("mail.example.com", 587);
    let mail = |port| server("mail.example.com", port);
    let expected = servers(mail(993), mail(587), None);
    assert_eq!(net.find("lena@example.com", true).await, expected);

    // A mailcow without any records: the mail exchanger is the server.
    let net = Fake::default()
        .exchanger("cow.example.org.")
        .greeting("cow.example.org", 993)
        .greeting("cow.example.org", 465);
    let cow = |port| server("cow.example.org", port);
    let expected = servers(cow(993), cow(465), Some("example.org"));
    assert_eq!(net.find("lena@example.com", true).await, expected);

    assert_eq!(Fake::default().find("lena@example.com", true).await, None);
}

#[tokio::test]
async fn odd_addresses_ask_nothing() {
    let net = Fake::default();
    for address in [
        "",
        "lena",
        "lena@",
        "lena@localhost",
        "lena@10.0.0.1",
        "l@a b.c",
    ] {
        assert_eq!(net.find(address, true).await, None, "{address}");
    }
    assert!(net.asked.lock().expect("asked").is_empty());
}
