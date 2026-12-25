//! What an IMAP form knows about the servers behind the typed address. The
//! onboarding and the add-account dialog share it.

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{EmailAddress, Language};
use ferripost_mail::server_lookup::MailServers;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Searching,
    Found(MailServers),
    Nothing,
}

/// The last address that was looked up and what came of it.
#[derive(Default)]
pub(crate) struct ServerLookup {
    address: String,
    state: State,
}

impl ServerLookup {
    /// The address to look up now, or `None` when it is not complete or was
    /// looked up already.
    pub(crate) fn start(&mut self, typed: &str) -> Option<String> {
        let typed = typed.trim();
        let (_, domain) = typed.rsplit_once('@')?;
        if typed == self.address || !domain.contains('.') || EmailAddress::parse(typed).is_err() {
            return None;
        }
        self.address = typed.to_owned();
        self.state = State::Searching;
        Some(self.address.clone())
    }

    /// Takes the answer for `address`. An answer for an older address does
    /// not count any more.
    pub(crate) fn finish(
        &mut self,
        address: &str,
        servers: Option<MailServers>,
    ) -> Option<&MailServers> {
        if !self.searching() || address != self.address {
            return None;
        }
        self.state = servers.map_or(State::Nothing, State::Found);
        self.found()
    }

    pub(crate) fn searching(&self) -> bool {
        matches!(self.state, State::Searching)
    }

    pub(crate) fn found(&self) -> Option<&MailServers> {
        match &self.state {
            State::Found(servers) => Some(servers),
            _ => None,
        }
    }

    /// Whether a lookup may write into the form: nothing is in the field for
    /// the server, or only what the last lookup put there.
    pub(crate) fn may_fill(&self, host: &str) -> bool {
        let host = host.trim();
        host.is_empty() || self.found().is_some_and(|found| found.imap.host == host)
    }

    /// The line about the servers, and whether it is a warning. There is none
    /// when the user typed another server.
    pub(crate) fn line(&self, language: Language, host: &str) -> Option<(String, bool)> {
        self.may_fill(host).then(|| self.state_line(language))
    }

    fn state_line(&self, language: Language) -> (String, bool) {
        let text = |key| (fmt(language, key, &[]), false);
        match &self.state {
            State::Idle => text(StringKey::ServersHint),
            State::Searching => text(StringKey::ServersSearching),
            State::Nothing => text(StringKey::ServersNotFound),
            State::Found(MailServers {
                imap,
                smtp,
                check_domain,
            }) => {
                let imap = format!("{}:{}", imap.host, imap.port);
                let smtp = format!("{}:{}", smtp.host, smtp.port);
                let (key, domain) = match check_domain {
                    Some(domain) => (StringKey::ServersCheck, domain.as_str()),
                    None => (StringKey::ServersFound, ""),
                };
                let values = [("imap", &*imap), ("smtp", &*smtp), ("domain", domain)];
                (fmt(language, key, &values), check_domain.is_some())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_mail::server_lookup::MailServer;

    fn servers() -> MailServers {
        let server = |port| MailServer {
            host: "mail.example.com".to_owned(),
            port,
        };
        MailServers {
            imap: server(993),
            smtp: server(465),
            check_domain: None,
        }
    }

    #[test]
    fn every_address_is_looked_up_once_and_old_answers_are_dropped() {
        let mut lookup = ServerLookup::default();
        for incomplete in ["", "lena", "lena@", "lena@example"] {
            assert_eq!(lookup.start(incomplete), None, "{incomplete}");
        }
        assert!(lookup.start("lena@example.org").is_some());
        assert!(lookup.start(" lena@example.com ").is_some());
        assert_eq!(lookup.start("lena@example.com"), None);
        assert_eq!(lookup.finish("lena@example.org", Some(servers())), None);
        assert!(lookup.searching());
        assert!(lookup.finish("lena@example.com", Some(servers())).is_some());
        assert!(lookup.line(Language::En, "typed.example.com").is_none());
        let line = lookup.line(Language::En, "mail.example.com");
        let (line, warning) = line.expect("line");
        assert!(line.contains("mail.example.com:465") && !warning);
        assert!(lookup.start("lena@example.net").is_some());
        assert_eq!(lookup.finish("lena@example.net", None), None);
        assert!(!lookup.searching());
    }
}
