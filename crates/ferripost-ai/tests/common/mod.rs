//! A small loopback HTTP server for provider tests.
#![allow(dead_code)] // Each test binary uses its own part of this module.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One captured HTTP request.
#[derive(Clone, Debug)]
pub struct CapturedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl CapturedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A scripted response: status, extra headers, body. `delay_ms` before the
/// body is written (SSE drip-feed).
#[derive(Clone)]
pub struct ScriptedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub chunks: Vec<(String, u64)>,
}

impl ScriptedResponse {
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            chunks: vec![(body.to_owned(), 0)],
        }
    }

    pub fn sse(chunks: Vec<(&str, u64)>) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
            chunks: chunks.into_iter().map(|(c, d)| (c.to_owned(), d)).collect(),
        }
    }
}

/// Spawns a loopback HTTP server on an ephemeral port. Every request is
/// captured; the handler picks the response. Returns (base_url, captured).
pub async fn spawn_server(
    handler: Arc<dyn Fn(&CapturedRequest) -> ScriptedResponse + Send + Sync>,
) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured2 = Arc::clone(&captured);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            let captured = Arc::clone(&captured2);
            tokio::spawn(async move {
                // Read the request head.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    let n = socket.read(&mut chunk).await.expect("read");
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
                        break pos;
                    }
                    if buf.len() > 1024 * 1024 {
                        return;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                let mut lines = head.split("\r\n");
                let request_line = lines.next().unwrap_or("");
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let mut headers = Vec::new();
                let mut content_length = 0usize;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_owned();
                        let value = v.trim().to_owned();
                        if key.eq_ignore_ascii_case("content-length") {
                            content_length = value.parse().unwrap_or(0);
                        }
                        headers.push((key, value));
                    }
                }
                // Read the body.
                let mut body = buf[header_end + 4..].to_vec();
                while body.len() < content_length {
                    let n = socket.read(&mut chunk).await.expect("read");
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                body.truncate(content_length);
                let request = CapturedRequest {
                    method,
                    path,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                };
                captured
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(request.clone());
                let response = handler(&request);
                // Write the response.
                let reason = match response.status {
                    200 => "OK",
                    400 => "Bad Request",
                    404 => "Not Found",
                    302 => "Found",
                    _ => "Status",
                };
                let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, reason);
                for (k, v) in &response.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("Connection: close\r\n");
                if response.chunks.len() == 1 && response.chunks[0].1 == 0 {
                    head.push_str(&format!(
                        "Content-Length: {}\r\n\r\n",
                        response.chunks[0].0.len()
                    ));
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(response.chunks[0].0.as_bytes()).await;
                } else {
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    for (chunk, delay_ms) in &response.chunks {
                        if *delay_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
                        }
                        if socket.write_all(chunk.as_bytes()).await.is_err() {
                            break; // client went away (cancellation)
                        }
                    }
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/v1"), captured)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
