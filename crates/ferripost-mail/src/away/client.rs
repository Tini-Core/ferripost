//! A small ManageSieve client (RFC 5804): just what it takes to add a script
//! beside those that are already on the server.
//!
//! The connection always starts with STARTTLS. Commands that carry the
//! password or change something exist only on [`SieveSession`], and that one is
//! only made after the TLS handshake.

use std::time::Duration;

use base64::Engine as _;
use ferripost_core::AppError;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::AwayError;
use crate::imap::{
    ImapAuth, WireError, WireImapConfig, build_tls_config, imap_io, read_exact_chunked,
    read_line_bounded, reject_crlf, write_all_chunked,
};
use crate::loopback_tls::ensure_loopback_peer;

/// Where mail servers offer ManageSieve.
pub const SIEVE_PORT: u16 = 4190;
/// Larger than any script a server accepts.
const MAX_LITERAL_BYTES: usize = 1024 * 1024;
const MAX_ANSWER_LINES: usize = 1_000;

impl From<WireError> for AwayError {
    fn from(error: WireError) -> Self {
        Self::Connection(error.into_app_error())
    }
}

fn broken() -> AwayError {
    AwayError::Connection(AppError::Unavailable)
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Atom(String),
    Text(String),
}

/// The words of one line, without a literal at its end. That one is announced
/// by its length.
fn split_line(line: &str) -> Option<(Vec<Token>, Option<usize>)> {
    let mut tokens = Vec::new();
    let mut rest = line.trim_end_matches(['\r', '\n']).trim_start();
    while let Some(first) = rest.chars().next() {
        match first {
            '"' => {
                let mut text = String::new();
                let mut chars = rest.char_indices().skip(1);
                let end = loop {
                    match chars.next()? {
                        (at, '"') => break at + 1,
                        (_, '\\') => text.push(chars.next()?.1),
                        (_, c) => text.push(c),
                    }
                };
                tokens.push(Token::Text(text));
                rest = &rest[end..];
            }
            '{' => {
                let length = rest.strip_prefix('{')?.strip_suffix('}')?;
                let length = length.strip_suffix('+').unwrap_or(length);
                return Some((tokens, Some(length.parse().ok()?)));
            }
            '(' | ')' => {
                tokens.push(Token::Atom(first.to_string()));
                rest = &rest[1..];
            }
            _ => {
                let end = rest.find([' ', '"', '(', ')']).unwrap_or(rest.len());
                tokens.push(Token::Atom(rest[..end].to_owned()));
                rest = &rest[end..];
            }
        }
        rest = rest.trim_start();
    }
    Some((tokens, None))
}

/// What the server answered to a command.
struct Answer {
    ok: bool,
    lines: Vec<Vec<Token>>,
}

struct Connection<S> {
    reader: BufReader<S>,
    timeout: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    fn new(stream: S, timeout: Duration) -> Self {
        Self {
            reader: BufReader::new(stream),
            timeout,
        }
    }

    async fn send(&mut self, bytes: &[u8], cancel: &CancellationToken) -> Result<(), AwayError> {
        let stream = self.reader.get_mut();
        Ok(write_all_chunked(stream, bytes, self.timeout, cancel).await?)
    }

    async fn line(&mut self, cancel: &CancellationToken) -> Result<Vec<Token>, AwayError> {
        let mut tokens = Vec::new();
        loop {
            let line = read_line_bounded(&mut self.reader, self.timeout, cancel).await?;
            let line = std::str::from_utf8(&line).map_err(|_| broken())?;
            let (more, literal) = split_line(line).ok_or_else(broken)?;
            tokens.extend(more);
            let Some(length) = literal else {
                return Ok(tokens);
            };
            if length > MAX_LITERAL_BYTES || tokens.len() > MAX_ANSWER_LINES {
                return Err(broken());
            }
            let mut text = vec![0; length];
            read_exact_chunked(&mut self.reader, &mut text, self.timeout, cancel).await?;
            tokens.push(Token::Text(String::from_utf8(text).map_err(|_| broken())?));
        }
    }

    async fn answer(&mut self, cancel: &CancellationToken) -> Result<Answer, AwayError> {
        let mut lines = Vec::new();
        loop {
            let line = self.line(cancel).await?;
            if let Some(Token::Atom(status)) = line.first() {
                let ok = status.eq_ignore_ascii_case("OK");
                if ok || status.eq_ignore_ascii_case("NO") {
                    return Ok(Answer { ok, lines });
                }
                // BYE, or something that is no answer.
                return Err(broken());
            }
            if lines.len() >= MAX_ANSWER_LINES {
                return Err(broken());
            }
            lines.push(line);
        }
    }
}

/// A string for a command. Names and scripts with line breaks go as literals.
fn quoted(text: &str) -> Result<String, AwayError> {
    reject_crlf(text).map_err(AwayError::Connection)?;
    Ok(super::script::quote(text))
}

/// A script on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScriptEntry {
    pub name: String,
    pub active: bool,
}

/// A signed-in connection.
pub(super) struct SieveSession<'a> {
    connection: Connection<TlsStream<TcpStream>>,
    /// The extensions of the filter language that the server knows.
    extensions: Vec<String>,
    cancel: &'a CancellationToken,
}

impl<'a> SieveSession<'a> {
    /// Connects to the port in `config`, which is otherwise that of the IMAP
    /// server.
    pub async fn connect(
        config: &WireImapConfig,
        cancel: &'a CancellationToken,
    ) -> Result<Self, AwayError> {
        let ImapAuth::Password { user, password } = &config.auth else {
            return Err(AwayError::NotOffered);
        };
        let tls_config = build_tls_config(config).map_err(AwayError::Connection)?;
        let server_name = ServerName::try_from(config.host.clone())
            .map_err(|_| AwayError::Connection(AppError::InvalidInput))?;
        let address = format!("{}:{}", config.host, config.port);
        let tcp = imap_io(config.connect_timeout, cancel, TcpStream::connect(address))
            .await
            .map_err(|_| AwayError::NoAnswer)?;
        if config.loopback_pinning.is_some() {
            let peer = tcp.peer_addr().map_err(|_| broken())?;
            ensure_loopback_peer(&peer).map_err(AwayError::Connection)?;
        }

        let mut plain = Connection::new(tcp, config.io_timeout);
        let greeting = plain.answer(cancel).await?;
        let offers_tls = greeting.lines.iter().any(
            |line| matches!(line.first(), Some(Token::Text(name)) if name.eq_ignore_ascii_case("STARTTLS")),
        );
        if !greeting.ok || !offers_tls {
            return Err(AwayError::NotOffered);
        }
        plain.send(b"STARTTLS\r\n", cancel).await?;
        // Anything after the answer could come from someone in between.
        if !plain.answer(cancel).await?.ok || !plain.reader.buffer().is_empty() {
            return Err(broken());
        }
        let connector = TlsConnector::from(tls_config);
        let tcp = plain.reader.into_inner();
        let tls = connector.connect(server_name, tcp);
        let tls = imap_io(config.io_timeout, cancel, tls).await?;

        let mut session = Self {
            connection: Connection::new(tls, config.io_timeout),
            extensions: Vec::new(),
            cancel,
        };
        // The server repeats what it offers, now that nobody can change it.
        let offer = session.connection.answer(cancel).await?;
        let offered = |wanted: &str| -> Vec<String> {
            let mut lines = offer.lines.iter();
            lines
                .find_map(|line| match line.as_slice() {
                    [Token::Text(name), Token::Text(value)]
                        if name.eq_ignore_ascii_case(wanted) =>
                    {
                        let words = value.split_ascii_whitespace();
                        Some(words.map(str::to_ascii_lowercase).collect())
                    }
                    _ => None,
                })
                .unwrap_or_default()
        };
        if !offered("SASL").iter().any(|name| name == "plain") {
            return Err(AwayError::NotOffered);
        }
        session.sign_in(user, password).await?;
        session.extensions = offered("SIEVE");
        Ok(session)
    }

    async fn sign_in(&mut self, user: &str, password: &Zeroizing<String>) -> Result<(), AwayError> {
        let plain = Zeroizing::new(format!("\0{user}\0{}", password.as_str()));
        let encoded = base64::engine::general_purpose::STANDARD.encode(plain.as_bytes());
        let encoded = Zeroizing::new(encoded);
        let command = Zeroizing::new(format!(
            "AUTHENTICATE \"PLAIN\" \"{}\"\r\n",
            encoded.as_str()
        ));
        self.connection
            .send(command.as_bytes(), self.cancel)
            .await?;
        if self.connection.answer(self.cancel).await?.ok {
            Ok(())
        } else {
            Err(AwayError::SignIn)
        }
    }

    pub fn knows(&self, extension: &str) -> bool {
        self.extensions.iter().any(|known| known == extension)
    }

    async fn run(&mut self, command: &str) -> Result<Vec<Vec<Token>>, AwayError> {
        self.connection
            .send(format!("{command}\r\n").as_bytes(), self.cancel)
            .await?;
        let answer = self.connection.answer(self.cancel).await?;
        if answer.ok {
            Ok(answer.lines)
        } else {
            Err(AwayError::Refused)
        }
    }

    pub async fn list(&mut self) -> Result<Vec<ScriptEntry>, AwayError> {
        let lines = self.run("LISTSCRIPTS").await?;
        let entries = lines.into_iter().map(|line| {
            let mut tokens = line.into_iter();
            let Some(Token::Text(name)) = tokens.next() else {
                return Err(broken());
            };
            let active = matches!(
                tokens.next(),
                Some(Token::Atom(word)) if word.eq_ignore_ascii_case("ACTIVE")
            );
            Ok(ScriptEntry { name, active })
        });
        entries.collect()
    }

    pub async fn get(&mut self, name: &str) -> Result<String, AwayError> {
        let lines = self.run(&format!("GETSCRIPT {}", quoted(name)?)).await?;
        match lines.into_iter().flatten().next() {
            Some(Token::Text(script)) => Ok(script),
            _ => Err(broken()),
        }
    }

    /// Stores a script. The server checks it first, and keeps what it had if
    /// it finds a mistake.
    pub async fn put(&mut self, name: &str, script: &str) -> Result<(), AwayError> {
        let command = format!(
            "PUTSCRIPT {} {{{}+}}\r\n{script}",
            quoted(name)?,
            script.len()
        );
        self.run(&command).await.map(|_| ())
    }

    /// Makes a script the one that runs, or none.
    pub async fn activate(&mut self, name: Option<&str>) -> Result<(), AwayError> {
        let name = quoted(name.unwrap_or_default())?;
        self.run(&format!("SETACTIVE {name}")).await.map(|_| ())
    }

    /// Says goodbye. Everything is done by then, so the answer doesn't matter.
    pub async fn close(mut self) {
        let _ = self.connection.send(b"LOGOUT\r\n", self.cancel).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Token {
        Token::Text(text.to_owned())
    }

    fn atom(text: &str) -> Token {
        Token::Atom(text.to_owned())
    }

    #[test]
    fn lines_fall_into_words_and_literals() {
        for (line, tokens, literal) in [
            (
                "\"a \\\"b\\\\\" ACTIVE\r\n",
                vec![text("a \"b\\"), atom("ACTIVE")],
                None,
            ),
            ("{12}\r\n", vec![], Some(12)),
            (
                "NO (QUOTA/MAXSIZE) {3+}\r\n",
                vec![atom("NO"), atom("("), atom("QUOTA/MAXSIZE"), atom(")")],
                Some(3),
            ),
            ("\"Grüße\"\r\n", vec![text("Grüße")], None),
            ("\"\"\r\n", vec![text("")], None),
            ("\r\n", vec![], None),
        ] {
            assert_eq!(split_line(line), Some((tokens, literal)), "{line}");
        }
        for line in [
            "\"open\r\n",
            "{12\r\n",
            "{x}\r\n",
            "\"end\\\r\n",
            "{99999999999999999999999}\r\n",
        ] {
            assert_eq!(split_line(line), None, "{line}");
        }
    }
}
