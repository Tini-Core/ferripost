//! A loopback HTTP server for the DAV tests.
#![allow(dead_code, reason = "no test file uses all of it")]

use std::io::{Read, Write};
use std::net::TcpListener as StdTcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A recorded HTTP request received by the mock server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A scripted response: status line + headers + body.
#[derive(Debug, Clone)]
pub struct MockResponse {
    status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl MockResponse {
    pub fn new(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: body.to_owned(),
        }
    }

    pub fn xml(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![(
                "content-type".into(),
                "application/xml; charset=utf-8".into(),
            )],
            body: body.to_owned(),
        }
    }

    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_owned(), v.to_owned()));
        self
    }
}

/// A loopback HTTP server that records requests and replays scripted responses.
pub struct MockServer {
    pub addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    responses: Arc<Mutex<Vec<MockResponse>>>,
    hits: Arc<AtomicUsize>,
    shutdown: Arc<AtomicUsize>,
}

impl MockServer {
    /// Start a server on 127.0.0.1:0. `handler` maps a recorded request to a response.
    pub fn start(
        handler: impl Fn(&RecordedRequest, usize) -> MockResponse + Send + Sync + 'static,
    ) -> Self {
        let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let responses: Arc<Mutex<Vec<MockResponse>>> = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let shutdown = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        {
            let requests = Arc::clone(&requests);
            let responses = Arc::clone(&responses);
            let hits = Arc::clone(&hits);
            let shutdown = Arc::clone(&shutdown);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if shutdown.load(Ordering::SeqCst) != 0 {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let hit = hits.fetch_add(1, Ordering::SeqCst);
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    // Read until we have the full request (headers + body per content-length).
                    let (header_end, content_length) = loop {
                        match stream.read(&mut tmp) {
                            Ok(0) => break (None, 0),
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                                    let headers = String::from_utf8_lossy(&buf[..pos]);
                                    let cl = headers
                                        .lines()
                                        .find_map(|l| {
                                            let (k, v) = l.split_once(':')?;
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                v.trim().parse::<usize>().ok()
                                            } else {
                                                None
                                            }
                                        })
                                        .unwrap_or(0);
                                    break (Some(pos), cl);
                                }
                            }
                            Err(_) => break (None, 0),
                        }
                    };
                    let Some(header_end) = header_end else {
                        continue;
                    };
                    let body_start = header_end + 4;
                    while buf.len() < body_start + content_length {
                        match stream.read(&mut tmp) {
                            Ok(0) => break,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                            Err(_) => break,
                        }
                    }
                    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let body = String::from_utf8_lossy(&buf[body_start..]).into_owned();
                    let mut lines = head.lines();
                    let request_line = lines.next().unwrap_or("");
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("").to_owned();
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            Some((k.trim().to_owned(), v.trim().to_owned()))
                        })
                        .collect();
                    let req = RecordedRequest {
                        method,
                        path,
                        headers,
                        body,
                    };
                    requests.lock().expect("lock").push(req.clone());
                    let resp = handler(&req, hit);
                    responses.lock().expect("lock").push(resp.clone());
                    let status_text = match resp.status {
                        200 => "OK",
                        207 => "Multi-Status",
                        301 => "Moved Permanently",
                        302 => "Found",
                        303 => "See Other",
                        307 => "Temporary Redirect",
                        308 => "Permanent Redirect",
                        400 => "Bad Request",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        409 => "Conflict",
                        412 => "Precondition Failed",
                        507 => "Insufficient Storage",
                        _ => "Status",
                    };
                    let mut out = format!("HTTP/1.1 {} {}\r\n", resp.status, status_text);
                    for (k, v) in &resp.headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str(&format!("content-length: {}\r\n", resp.body.len()));
                    out.push_str("connection: close\r\n\r\n");
                    out.push_str(&resp.body);
                    let _ = stream.write_all(out.as_bytes());
                    let _ = stream.flush();
                }
            });
        }

        Self {
            addr,
            requests,
            responses,
            hits,
            shutdown,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.store(1, Ordering::SeqCst);
        // Wake the accept loop so it can observe the shutdown flag.
        let _ = std::net::TcpStream::connect(self.addr);
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
