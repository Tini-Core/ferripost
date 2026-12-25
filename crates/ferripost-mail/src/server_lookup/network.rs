//! The real network behind the server lookup.

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::AppError;
use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::RData;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;

use super::{MailServer, Network};

const FILE_TIMEOUT: Duration = Duration::from_secs(6);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const GREETING_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_MOVES: usize = 3;

pub struct LiveNetwork {
    http: reqwest::Client,
    /// `None` when this computer has no DNS settings.
    dns: Option<TokioResolver>,
    tls: TlsConnector,
}

impl LiveNetwork {
    /// Must be called on the Tokio runtime.
    pub fn new() -> Result<Self, AppError> {
        ferripost_core::ensure_hybrid_tls_provider()?;
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::limited(MAX_MOVES))
            .timeout(FILE_TIMEOUT)
            .build()
            .map_err(|_| AppError::Unavailable)?;
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls =
            rustls::ClientConfig::builder_with_provider(ferripost_core::hybrid_crypto_provider())
                .with_safe_default_protocol_versions()
                .map_err(|_| AppError::Unavailable)?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Ok(Self {
            http,
            dns: TokioResolver::builder_tokio()
                .ok()
                .and_then(|builder| builder.build().ok()),
            tls: TlsConnector::from(Arc::new(tls)),
        })
    }

    async fn greeting(&self, server: &MailServer) -> Option<bool> {
        let tcp = TcpStream::connect((server.host.as_str(), server.port))
            .await
            .ok()?;
        // Port 587 greets before the encryption starts. The certificate is
        // checked when the first mail is sent.
        if server.port == 587 {
            return starts_with(tcp, b"220").await;
        }
        let name = ServerName::try_from(server.host.clone()).ok()?;
        let stream = self.tls.connect(name, tcp).await.ok()?;
        let expected: &[u8] = if server.port == 465 { b"220" } else { b"* OK" };
        starts_with(stream, expected).await
    }
}

async fn starts_with(mut stream: impl AsyncRead + Unpin, expected: &[u8]) -> Option<bool> {
    let mut start = vec![0; expected.len()];
    stream.read_exact(&mut start).await.ok()?;
    Some(start == expected)
}

impl Network for LiveNetwork {
    async fn file(&self, url: &str) -> Option<String> {
        let mut response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > MAX_FILE_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).ok()
    }

    async fn services(&self, name: &str) -> Vec<MailServer> {
        let Some(dns) = &self.dns else {
            return Vec::new();
        };
        let Ok(Ok(found)) = timeout(DNS_TIMEOUT, dns.srv_lookup(name)).await else {
            return Vec::new();
        };
        let mut records: Vec<_> = found
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                RData::SRV(srv) => Some(srv),
                _ => None,
            })
            .collect();
        records.sort_by_key(|srv| (srv.priority, std::cmp::Reverse(srv.weight)));
        records
            .into_iter()
            .map(|srv| MailServer {
                host: srv.target.to_ascii().trim_end_matches('.').to_owned(),
                port: srv.port,
            })
            .collect()
    }

    async fn mail_exchanger(&self, domain: &str) -> Option<String> {
        let lookup = self.dns.as_ref()?.mx_lookup(format!("{domain}."));
        let found = timeout(DNS_TIMEOUT, lookup).await.ok()?.ok()?;
        let records = found.answers().iter().filter_map(|record| {
            let RData::MX(mx) = &record.data else {
                return None;
            };
            Some(mx)
        });
        let best = records.min_by_key(|mx| mx.preference)?;
        Some(best.exchange.to_ascii())
    }

    async fn greets(&self, server: &MailServer) -> bool {
        let greeting = timeout(GREETING_TIMEOUT, self.greeting(server)).await;
        matches!(greeting, Ok(Some(true)))
    }
}
