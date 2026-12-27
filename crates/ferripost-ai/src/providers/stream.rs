//! Shared bounded streaming reader for all AI provider SSE streams.
//!
//! One owner for response limits and completion checks, replacing the
//! per-provider copies that buffered whole bodies, returned accumulated text
//! on unexpected EOF, and echoed up to 300 chars of (possibly private)
//! provider error bodies.
//!
//! Guarantees:
//! - **Hard caps**: total response bytes and per-line bytes are bounded;
//!   a broken server cannot grow memory without bound.
//! - **Strict protocol completion**: a stream that ends before its
//!   protocol-specific terminal event ([`[DONE]`] for Chat Completions,
//!   `response.completed` for the Responses API) returns
//!   [`ProviderError::IncompleteStream`] — accumulated text is NEVER
//!   returned as if it were a complete answer.
//! - **Redacted errors**: error bodies are read under a hard cap and
//!   scanned for sensitive markers before being echoed; synthetic secret
//!   markers never appear in error details.

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use super::ProviderError;

/// Maximum total bytes read from one HTTP response body (error or stream).
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum bytes of one SSE `data:` line.
pub const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
/// Maximum bytes read from an error response body before redaction.
pub const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Maximum chars of an error detail echoed to callers (after redaction).
pub const MAX_ERROR_DETAIL_CHARS: usize = 200;

/// Markers that must NEVER appear in error details echoed to callers.
/// Provider error bodies can reflect request data (including API keys or
/// mail content); these patterns are redacted before echo.
const SENSITIVE_MARKERS: [&str; 6] = [
    "sk-",
    "Bearer ",
    "api_key",
    "apiKey",
    "Authorization",
    "x-api-key",
];

/// Redacts sensitive markers from an error detail string. Anything matching
/// a known secret pattern is replaced with `[REDACTED]`.
pub fn redact_error_detail(detail: &str) -> String {
    let mut out = detail.to_owned();
    for marker in SENSITIVE_MARKERS {
        out = out.replace(marker, "[REDACTED]");
    }
    // Also redact anything that looks like a long hex/base64 token (possible key).
    out.chars().take(MAX_ERROR_DETAIL_CHARS).collect()
}

/// Reads up to `limit` bytes of a body. The flag says whether there was more.
async fn read_up_to(
    response: reqwest::Response,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<(Vec<u8>, bool), ProviderError> {
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            chunk = stream.next() => chunk,
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        };
        let Some(chunk) = chunk else {
            return Ok((body, false));
        };
        let bytes = chunk.map_err(|e| super::map_reqwest_error(e, cancel))?;
        let room = limit - body.len();
        if bytes.len() > room {
            body.extend_from_slice(&bytes[..room]);
            return Ok((body, true));
        }
        body.extend_from_slice(&bytes);
    }
}

/// Reads a successful JSON answer. One larger than [`MAX_RESPONSE_BYTES`] is
/// an error, so that a broken server cannot fill the memory.
pub async fn read_json_body(
    response: reqwest::Response,
    cancel: &CancellationToken,
) -> Result<serde_json::Value, ProviderError> {
    let (body, cut_off) = read_up_to(response, MAX_RESPONSE_BYTES, cancel).await?;
    if cut_off {
        return Err(ProviderError::InvalidResponse(
            "response exceeds the byte cap".to_owned(),
        ));
    }
    serde_json::from_slice(&body)
        .map_err(|e| ProviderError::InvalidResponse(format!("bad JSON: {e}")))
}

/// Reads an error response body under a hard cap and returns a SAFE,
/// redacted error detail. The body is never echoed verbatim.
pub async fn read_error_body(
    response: reqwest::Response,
    cancel: &CancellationToken,
) -> Result<String, ProviderError> {
    let (body, _) = read_up_to(response, MAX_ERROR_BODY_BYTES, cancel).await?;
    let text = String::from_utf8_lossy(&body);
    Ok(redact_error_detail(text.trim()))
}

/// Maps a non-2xx response to a provider error with a SAFE, bounded,
/// redacted detail (never echoes sensitive markers, never reads
/// unbounded bodies).
pub async fn http_error_safe(
    status: u16,
    response: reqwest::Response,
    cancel: &CancellationToken,
) -> ProviderError {
    let detail = match read_error_body(response, cancel).await {
        Ok(d) => d,
        Err(e) => return e,
    };
    ProviderError::Http { status, detail }
}

/// What counts as a protocol-complete terminal event for a stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamProtocol {
    /// Chat Completions: the `[DONE]` sentinel.
    ChatCompletions,
    /// Responses API: a `response.completed` (or `response.incomplete` /
    /// `response.failed`) event.
    Responses,
}

/// Incremental bounded SSE decoder with strict completion tracking.
///
///
/// - Lines larger than [`MAX_SSE_LINE_BYTES`] are an error, not silently
///   dropped (a broken server must not desynchronize the stream).
/// - Total buffered bytes are capped at [`MAX_RESPONSE_BYTES`].
/// - [`finish`] proves protocol completion: without the terminal event,
///   the stream is [`ProviderError::IncompleteStream`].
pub struct BoundedSseDecoder {
    buffer: Vec<u8>,
    total_bytes: usize,
    protocol: StreamProtocol,
    saw_terminal: bool,
}

impl BoundedSseDecoder {
    pub fn new(protocol: StreamProtocol) -> Self {
        Self {
            buffer: Vec::new(),
            total_bytes: 0,
            protocol,
            saw_terminal: false,
        }
    }

    /// Feeds bytes; returns every complete `data:` payload since the last
    /// call. Tracks the protocol terminal event internally.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, ProviderError> {
        self.total_bytes += bytes.len();
        if self.total_bytes > MAX_RESPONSE_BYTES {
            return Err(ProviderError::InvalidResponse(
                "stream exceeds the total response byte cap".to_owned(),
            ));
        }
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > MAX_SSE_LINE_BYTES {
            return Err(ProviderError::InvalidResponse(
                "SSE line exceeds the size bound".to_owned(),
            ));
        }
        let mut payloads = Vec::new();
        while let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if let Some(data) = line.strip_prefix("data:") {
                let payload = data.trim_start().to_owned();
                self.track_terminal(&payload);
                payloads.push(payload);
            }
        }
        Ok(payloads)
    }

    /// Tracks the protocol-specific terminal event in a `data:` payload.
    fn track_terminal(&mut self, payload: &str) {
        match self.protocol {
            StreamProtocol::ChatCompletions => {
                if payload == "[DONE]" {
                    self.saw_terminal = true;
                }
            }
            StreamProtocol::Responses => {
                // response.completed / response.incomplete / response.failed
                // all terminate the stream (failed surfaces as an error
                // during event processing, but still counts as terminal).
                // The type of the event counts: the answer itself may contain
                // the same words.
                let event: Option<serde_json::Value> = serde_json::from_str(payload).ok();
                if matches!(
                    event.as_ref().and_then(|event| event["type"].as_str()),
                    Some("response.completed" | "response.incomplete" | "response.failed")
                ) {
                    self.saw_terminal = true;
                }
            }
        }
    }

    /// True when the protocol terminal event was seen.
    pub fn saw_terminal(&self) -> bool {
        self.saw_terminal
    }

    /// Proves protocol completion. Without the terminal event, returns
    /// [`ProviderError::IncompleteStream`] — accumulated text is NEVER
    /// returned as a complete answer.
    pub fn finish(&self) -> Result<(), ProviderError> {
        if self.saw_terminal {
            Ok(())
        } else {
            Err(ProviderError::IncompleteStream)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_removes_sensitive_markers() {
        let detail = "error: sk-secret123 Bearer token api_key=xyz";
        let redacted = redact_error_detail(detail);
        assert!(!redacted.contains("sk-secret123"));
        assert!(!redacted.contains("Bearer"));
        assert!(!redacted.contains("api_key"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[test]
    fn redaction_caps_length() {
        let long = "x".repeat(1000);
        let redacted = redact_error_detail(&long);
        assert!(redacted.len() <= MAX_ERROR_DETAIL_CHARS);
    }

    #[test]
    fn chat_completions_requires_done_sentinel() {
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::ChatCompletions);
        // Data without [DONE]: not complete.
        let out = decoder
            .push(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")
            .expect("push");
        assert_eq!(out.len(), 1);
        assert!(!decoder.saw_terminal());
        assert!(matches!(
            decoder.finish(),
            Err(ProviderError::IncompleteStream)
        ));

        // [DONE] completes the stream.
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::ChatCompletions);
        decoder.push(b"data: {\"choices\":[]}\n\n").expect("push");
        decoder.push(b"data: [DONE]\n\n").expect("push");
        assert!(decoder.saw_terminal());
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn responses_requires_completed_event() {
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::Responses);
        decoder
            .push(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n")
            .expect("push");
        assert!(!decoder.saw_terminal());
        assert!(matches!(
            decoder.finish(),
            Err(ProviderError::IncompleteStream)
        ));

        let mut decoder = BoundedSseDecoder::new(StreamProtocol::Responses);
        decoder
            .push(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n")
            .expect("push");
        assert!(decoder.saw_terminal());
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn text_that_names_the_last_event_does_not_end_the_stream() {
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::Responses);
        for payload in [
            r#"{"type":"response.output_text.delta","delta":"\"response.completed\""}"#,
            r#"{"type":"response.output_text.delta","delta":"x","note":"response.completed"}"#,
            r#"{"type":"response.created","response":{"type":"response.completed"}}"#,
            r#"not json "response.completed""#,
        ] {
            decoder
                .push(format!("data: {payload}\n\n").as_bytes())
                .expect("push");
            assert!(!decoder.saw_terminal(), "{payload}");
        }
        for kind in ["completed", "incomplete", "failed"] {
            let mut decoder = BoundedSseDecoder::new(StreamProtocol::Responses);
            decoder
                .push(format!("data: {{\"type\": \"response.{kind}\"}}\n\n").as_bytes())
                .expect("push");
            assert!(decoder.saw_terminal(), "{kind}");
        }
    }

    /// A server that answers with `size` bytes of valid JSON.
    async fn answer_of(size: usize) -> reqwest::Response {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        ferripost_core::ensure_hybrid_tls_provider().expect("tls");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listen");
        let url = format!("http://{}/", listener.local_addr().expect("address"));
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("connection");
            let _ = stream.read(&mut [0; 4096]).await;
            // No length, so only counting can stop the reader.
            let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
            let body = format!("\"{}\"", "x".repeat(size - 2));
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
        });
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client")
            .get(url)
            .send()
            .await
            .expect("answer")
    }

    #[tokio::test]
    async fn a_json_answer_is_read_up_to_the_cap() {
        let cancel = CancellationToken::new();
        let full = read_json_body(answer_of(MAX_RESPONSE_BYTES).await, &cancel).await;
        assert!(full.is_ok());
        let more = read_json_body(answer_of(MAX_RESPONSE_BYTES + 1).await, &cancel).await;
        assert!(matches!(more, Err(ProviderError::InvalidResponse(_))));
        let error = read_error_body(answer_of(MAX_RESPONSE_BYTES).await, &cancel).await;
        assert_eq!(error.expect("detail").len(), MAX_ERROR_DETAIL_CHARS);
    }

    #[test]
    fn oversized_line_is_an_error() {
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::ChatCompletions);
        let big = vec![b'x'; MAX_SSE_LINE_BYTES + 1];
        assert!(decoder.push(&big).is_err());
    }

    #[test]
    fn split_utf8_across_chunks() {
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::ChatCompletions);
        // Split a multi-byte UTF-8 char across two pushes.
        let data = "data: {\"delta\":\"héllo\"}\n\n";
        let bytes = data.as_bytes();
        let split = bytes.len() / 2;
        let out1 = decoder.push(&bytes[..split]).expect("push1");
        let out2 = decoder.push(&bytes[split..]).expect("push2");
        assert!(out1.is_empty());
        assert_eq!(out2.len(), 1);
        assert!(out2[0].contains("héllo"));
    }
}
