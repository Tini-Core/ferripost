//! Live network connections audit model.
//!
//! Pure projection of every outbound host Ferripost can contact, its scope
//! (`Local` vs `External`), and its live status under `localOnly` / settings.

use crate::KeyLookup;

/// Thunderbird's directory of mail providers. It is asked for the servers of a
/// new account when its mail domain names none.
pub const MAIL_DIRECTORY_HOST: &str = "autoconfig.thunderbird.net";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    Mail,
    OAuth,
    Calendar,
    Ai,
    Updates,
    Embeddings,
    SpeechModel,
    PgpLookup,
    ServerLookup,
    Unsubscribe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionScope {
    Local,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    Active,
    Blocked,
    ManualOnly,
    OnDemand,
    Cached,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkConnection {
    pub kind: ConnectionKind,
    /// The name of the account or profile, empty for services of the app.
    pub label: String,
    pub host: String,
    pub scope: ConnectionScope,
    pub status: ConnectionStatus,
    /// What an AI profile is used for.
    pub tasks: Vec<NetworkTask>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkTask {
    Sort,
    Write,
    Dictate,
    Decide,
}

#[derive(Debug, Clone)]
pub struct MailConnectionInput {
    pub label: String,
    pub imap_host: String,
    pub smtp_host: String,
    pub provider: String,
}

#[derive(Debug, Clone)]
pub struct CalendarConnectionInput {
    pub label: String,
    pub server_url: String,
}

#[derive(Debug, Clone)]
pub struct AiConnectionInput {
    pub label: String,
    pub base_url: String,
    pub is_local: bool,
    pub tasks: Vec<NetworkTask>,
}

#[derive(Debug, Clone, Default)]
pub struct NetworkConnectionsInput {
    pub local_only: bool,
    pub ai_enabled: bool,
    pub auto_update: bool,
    pub update_url: Option<String>,
    pub embeddings_cached: bool,
    pub speech_cached: bool,
    pub pgp_key_lookup: KeyLookup,
    pub pgp_keyserver: String,
    pub mail_accounts: Vec<MailConnectionInput>,
    pub calendar_accounts: Vec<CalendarConnectionInput>,
    pub ai_profiles: Vec<AiConnectionInput>,
}

pub fn build_network_connections(input: &NetworkConnectionsInput) -> Vec<NetworkConnection> {
    let mut rows = Vec::new();

    for mail in &input.mail_accounts {
        let scope = host_scope(&mail.imap_host);
        rows.push(NetworkConnection {
            kind: ConnectionKind::Mail,
            label: mail.label.clone(),
            host: if mail.imap_host == mail.smtp_host || mail.smtp_host.is_empty() {
                mail.imap_host.clone()
            } else {
                format!("{} / {}", mail.imap_host, mail.smtp_host)
            },
            scope,
            status: ConnectionStatus::Active,
            tasks: Vec::new(),
        });
        let oauth_host = match mail.provider.as_str() {
            "gmail" => Some("oauth2.googleapis.com"),
            "microsoft" => Some("login.microsoftonline.com"),
            _ => None,
        };
        if let Some(host) = oauth_host {
            rows.push(NetworkConnection {
                kind: ConnectionKind::OAuth,
                label: mail.label.clone(),
                host: host.into(),
                scope: ConnectionScope::External,
                status: ConnectionStatus::Active,
                tasks: Vec::new(),
            });
        }
    }

    for cal in &input.calendar_accounts {
        let host = url_host(&cal.server_url).unwrap_or_else(|| cal.server_url.clone());
        // Google and Microsoft sign in through the browser, and Google keeps
        // contacts and free times elsewhere.
        let (host, sign_in) = match host.as_str() {
            "apidata.googleusercontent.com" => (
                format!("{host} / www.googleapis.com / people.googleapis.com"),
                Some("oauth2.googleapis.com"),
            ),
            "graph.microsoft.com" => (host, Some("login.microsoftonline.com")),
            _ => (host, None),
        };
        let mut row = |kind, host: String, scope| {
            rows.push(NetworkConnection {
                kind,
                label: cal.label.clone(),
                host,
                scope,
                status: ConnectionStatus::Active,
                tasks: Vec::new(),
            });
        };
        let scope = match sign_in {
            Some(_) => ConnectionScope::External,
            None => host_scope(&host),
        };
        row(ConnectionKind::Calendar, host, scope);
        if let Some(host) = sign_in {
            row(
                ConnectionKind::OAuth,
                host.to_owned(),
                ConnectionScope::External,
            );
        }
    }

    for ai in &input.ai_profiles {
        if ai.tasks.is_empty() {
            continue;
        }
        let host = url_host(&ai.base_url).unwrap_or_else(|| ai.base_url.clone());
        let scope = if ai.is_local || host_scope(&host) == ConnectionScope::Local {
            ConnectionScope::Local
        } else {
            ConnectionScope::External
        };
        let status = if !input.ai_enabled {
            ConnectionStatus::Off
        } else if input.local_only && scope == ConnectionScope::External {
            ConnectionStatus::Blocked
        } else {
            ConnectionStatus::Active
        };
        rows.push(NetworkConnection {
            kind: ConnectionKind::Ai,
            label: ai.label.clone(),
            host,
            scope,
            status,
            tasks: ai.tasks.clone(),
        });
    }

    // Software updates
    let update_host = input
        .update_url
        .as_deref()
        .and_then(url_host)
        .unwrap_or_else(|| "api.github.com".into());
    let update_status = if input.local_only {
        ConnectionStatus::Blocked
    } else if input.auto_update {
        ConnectionStatus::Active
    } else {
        ConnectionStatus::ManualOnly
    };
    rows.push(NetworkConnection {
        kind: ConnectionKind::Updates,
        label: String::new(),
        host: update_host,
        scope: ConnectionScope::External,
        status: update_status,
        tasks: Vec::new(),
    });

    // Downloads of the models that run on this device
    for (kind, cached) in [
        (ConnectionKind::Embeddings, input.embeddings_cached),
        (ConnectionKind::SpeechModel, input.speech_cached),
    ] {
        rows.push(NetworkConnection {
            kind,
            label: String::new(),
            host: "huggingface.co".into(),
            scope: ConnectionScope::External,
            status: match (cached, input.local_only) {
                (true, _) => ConnectionStatus::Cached,
                (false, true) => ConnectionStatus::Blocked,
                (false, false) => ConnectionStatus::OnDemand,
            },
            tasks: Vec::new(),
        });
    }

    // PGP key lookup
    let pgp_status = match input.pgp_key_lookup {
        KeyLookup::Off => ConnectionStatus::Off,
        _ if input.local_only => ConnectionStatus::Blocked,
        _ => ConnectionStatus::OnDemand,
    };
    let pgp_host = if input.pgp_key_lookup == KeyLookup::Wkd {
        "WKD".into()
    } else {
        url_host(&input.pgp_keyserver).unwrap_or_else(|| "keys.openpgp.org".into())
    };
    rows.push(NetworkConnection {
        kind: ConnectionKind::PgpLookup,
        label: String::new(),
        host: pgp_host,
        scope: ConnectionScope::External,
        status: pgp_status,
        tasks: Vec::new(),
    });

    // Mail servers of a new account
    rows.push(NetworkConnection {
        kind: ConnectionKind::ServerLookup,
        label: String::new(),
        host: MAIL_DIRECTORY_HOST.into(),
        scope: ConnectionScope::External,
        status: if input.local_only {
            ConnectionStatus::Blocked
        } else {
            ConnectionStatus::OnDemand
        },
        tasks: Vec::new(),
    });

    // The senders of newsletters that the user leaves
    rows.push(NetworkConnection {
        kind: ConnectionKind::Unsubscribe,
        label: String::new(),
        host: "List-Unsubscribe".into(),
        scope: ConnectionScope::External,
        status: if input.local_only {
            ConnectionStatus::Blocked
        } else {
            ConnectionStatus::OnDemand
        },
        tasks: Vec::new(),
    });

    rows
}

fn url_host(raw: &str) -> Option<String> {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
}

fn host_scope(host: &str) -> ConnectionScope {
    let bare = host.split(':').next().unwrap_or(host);
    if crate::is_loopback_host(bare) {
        ConnectionScope::Local
    } else {
        ConnectionScope::External
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendars_of_google_and_microsoft_name_every_host() {
        let calendar = |label: &str, server: &str| CalendarConnectionInput {
            label: label.into(),
            server_url: server.into(),
        };
        let rows = build_network_connections(&NetworkConnectionsInput {
            calendar_accounts: vec![
                calendar("Nextcloud", "cloud.example.org"),
                calendar("Google", "apidata.googleusercontent.com"),
                calendar("Microsoft", "graph.microsoft.com"),
            ],
            ..Default::default()
        });
        let hosts = |label| {
            let rows = rows.iter().filter(move |row| row.label == label);
            rows.map(|row| row.host.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(hosts("Nextcloud"), ["cloud.example.org"]);
        assert_eq!(
            hosts("Google"),
            [
                "apidata.googleusercontent.com / www.googleapis.com / people.googleapis.com",
                "oauth2.googleapis.com"
            ]
        );
        assert_eq!(
            hosts("Microsoft"),
            ["graph.microsoft.com", "login.microsoftonline.com"]
        );
    }

    #[test]
    fn local_only_blocks_external_ai_and_updates_but_keeps_local_ai() {
        let rows = build_network_connections(&NetworkConnectionsInput {
            local_only: true,
            ai_enabled: true,
            auto_update: true,
            pgp_key_lookup: KeyLookup::WkdAndKeyserver,
            pgp_keyserver: "https://keys.openpgp.org".into(),
            ai_profiles: vec![
                AiConnectionInput {
                    label: "Ollama".into(),
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    is_local: true,
                    tasks: vec![NetworkTask::Sort],
                },
                AiConnectionInput {
                    label: "OpenRouter".into(),
                    base_url: "https://openrouter.ai/api/v1".into(),
                    is_local: false,
                    tasks: vec![NetworkTask::Write],
                },
            ],
            ..Default::default()
        });
        let ollama = rows.iter().find(|r| r.label == "Ollama").expect("ollama");
        assert_eq!(ollama.status, ConnectionStatus::Active);
        assert_eq!(ollama.scope, ConnectionScope::Local);

        let openrouter = rows
            .iter()
            .find(|r| r.label == "OpenRouter")
            .expect("openrouter");
        assert_eq!(openrouter.status, ConnectionStatus::Blocked);

        let updates = rows
            .iter()
            .find(|r| r.kind == ConnectionKind::Updates)
            .expect("updates");
        assert_eq!(updates.status, ConnectionStatus::Blocked);

        let speech = rows
            .iter()
            .find(|r| r.kind == ConnectionKind::SpeechModel)
            .expect("speech model");
        assert_eq!(speech.status, ConnectionStatus::Blocked);

        let directory = rows
            .iter()
            .find(|r| r.kind == ConnectionKind::ServerLookup)
            .expect("directory of mail providers");
        assert_eq!(directory.status, ConnectionStatus::Blocked);

        let newsletters = rows
            .iter()
            .find(|r| r.kind == ConnectionKind::Unsubscribe)
            .expect("newsletters");
        assert_eq!(newsletters.status, ConnectionStatus::Blocked);
    }
}
