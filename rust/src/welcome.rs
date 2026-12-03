//! The welcome and setup page, shown in the browser.
//!
//! One small page is served on 127.0.0.1 at a random port.  Its address
//! holds a random key, required for every change, and requests must name
//! 127.0.0.1 as their host, so other web pages can't use it.  The server
//! stops after half an hour without requests and starts again, with a new
//! key, when needed.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::app::{App, MODES, REFRESH_CHOICES};

const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

const PAGE: &str = include_str!("../../rmdrive/welcome_page/index.html");
const ASSETS: &[(&str, &str, &[u8])] = &[
    ("files.png", "image/png", include_bytes!("../../rmdrive/welcome_page/files.png")),
    ("tray.png", "image/png", include_bytes!("../../rmdrive/welcome_page/tray.png")),
    ("rmdrive.svg", "image/svg+xml", include_bytes!("../../rmdrive/welcome_page/rmdrive.svg")),
    (
        "source-serif-4-latin-400-normal.woff2",
        "font/woff2",
        include_bytes!("../../rmdrive/welcome_page/source-serif-4-latin-400-normal.woff2"),
    ),
    (
        "source-serif-4-latin-600-normal.woff2",
        "font/woff2",
        include_bytes!("../../rmdrive/welcome_page/source-serif-4-latin-600-normal.woff2"),
    ),
];
const SECURITY_HEADERS: &[(&str, &str)] = &[
    ("Cache-Control", "no-store"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    (
        "Content-Security-Policy",
        "default-src 'none'; img-src 'self'; font-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
];

struct Running {
    port: u16,
    key: String,
}

pub struct WelcomeServer {
    running: Mutex<Option<Running>>,
    last_request: Arc<Mutex<Instant>>,
}

struct Response {
    code: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

fn error(code: u16, message: &str) -> Response {
    Response { code, content_type: "application/json", body: json!({"error": message}).to_string().into_bytes() }
}

/// Compare without leaking where they differ through timing.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl WelcomeServer {
    pub fn new() -> WelcomeServer {
        WelcomeServer { running: Mutex::new(None), last_request: Arc::new(Mutex::new(Instant::now())) }
    }

    pub fn url(&self) -> Option<String> {
        self.running.lock().unwrap().as_ref().map(|r| format!("http://127.0.0.1:{}/?key={}", r.port, r.key))
    }

    /// Start serving, if not already, and return the page's address.
    pub async fn start(&self, app: Arc<App>) -> std::io::Result<String> {
        if let Some(url) = self.url() {
            return Ok(url);
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mut raw = [0u8; 24];
        rand::fill(&mut raw);
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        *self.running.lock().unwrap() = Some(Running { port, key: key.clone() });
        *self.last_request.lock().unwrap() = Instant::now();
        let last = self.last_request.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    conn = listener.accept() => {
                        if let Ok((stream, _)) = conn {
                            let app = app.clone();
                            let key = key.clone();
                            let last = last.clone();
                            tokio::spawn(async move {
                                let _ = tokio::time::timeout(Duration::from_secs(30), serve(stream, app, port, &key, &last)).await;
                            });
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {
                        if last.lock().unwrap().elapsed() >= IDLE {
                            break;
                        }
                    }
                }
            }
            *app.welcome.running.lock().unwrap() = None;
        });
        Ok(self.url().unwrap())
    }
}

async fn serve(mut stream: TcpStream, app: Arc<App>, port: u16, key: &str, last: &Mutex<Instant>) {
    let resp = match read_request(&mut stream).await {
        Ok(Some((method, target, headers, body))) => {
            *last.lock().unwrap() = Instant::now();
            route(&app, port, key, &method, &target, &headers, &body).await
        }
        Ok(None) => return,
        Err(r) => r,
    };
    let reason = match resp.code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.code,
        resp.content_type,
        resp.body.len()
    );
    for (k, v) in SECURITY_HEADERS {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend(resp.body);
    let _ = stream.write_all(&out).await;
    let _ = stream.shutdown().await;
}

type Request = (String, String, Vec<(String, String)>, Vec<u8>);

async fn read_request(stream: &mut TcpStream) -> Result<Option<Request>, Response> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let split = loop {
        if let Some(p) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if data.len() > MAX_HEADER {
            return Err(error(431, "Request too large"));
        }
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return Ok(None),
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    };
    let head: String = data[..split].iter().map(|&b| b as char).collect(); // latin-1
    let mut body = data[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let first: Vec<&str> = lines.next().unwrap_or("").splitn(3, ' ').collect();
    if first.len() < 3 {
        return Err(error(400, "Bad request"));
    }
    let headers: Vec<(String, String)> = lines
        .map(|l| {
            let (n, v) = l.split_once(':').unwrap_or((l, ""));
            (n.trim().to_lowercase(), v.trim().to_string())
        })
        .collect();
    let length: usize = headers
        .iter()
        .rev()
        .find(|(n, _)| n == "content-length")
        .map(|(_, v)| v.parse().unwrap_or(0))
        .unwrap_or(0);
    if length > MAX_BODY {
        return Err(error(413, "Request too large"));
    }
    while body.len() < length {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return Ok(None),
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(length);
    Ok(Some((first[0].to_string(), first[1].to_string(), headers, body)))
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).unwrap_or("")
}

fn query_param(query: &str, name: &str) -> String {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == name {
            return percent_decode(v);
        }
    }
    String::new()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn route(
    app: &Arc<App>,
    port: u16,
    key: &str,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    // Requests must be addressed to us by number, which stops other web pages
    // from reaching us through a name of their own (DNS rebinding)
    let host = header(headers, "host");
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return error(403, "Wrong host");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.split('#').next().unwrap_or("");

    if let Some(name) = path.strip_prefix("/assets/") {
        if method == "GET" {
            return match ASSETS.iter().find(|(n, _, _)| *n == name) {
                Some((_, t, data)) => Response { code: 200, content_type: t, body: data.to_vec() },
                None => error(404, "Not found"),
            };
        }
    }
    if path == "/" && method == "GET" {
        if !same(&query_param(query, "key"), key) {
            return Response {
                code: 403,
                content_type: "text/plain; charset=utf-8",
                body: b"This page has expired. Open it again from the rM Drive menu.".to_vec(),
            };
        }
        return Response { code: 200, content_type: "text/html; charset=utf-8", body: page(app, key).into_bytes() };
    }
    if let Some(name) = path.strip_prefix("/api/") {
        if !same(header(headers, "x-rmdrive-key"), key) {
            return error(403, "This page has expired; open it again from the rM Drive menu");
        }
        if method != "POST" {
            return error(405, "Use POST");
        }
        if header(headers, "content-type").split(';').next() != Some("application/json") {
            return error(400, "Send JSON");
        }
        let request: Value = if body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(_) => return error(400, "Bad JSON"),
            }
        };
        let result = match name {
            "settings" => Ok(app.current_settings()),
            "save" => app.apply_settings(&request).await,
            "choose-folder" => {
                let start = app.current_settings()["backup_folder"].as_str().unwrap_or("").to_string();
                let folder = tokio::task::spawn_blocking(move || crate::dialogs::choose_folder("Where should backups go?", &start))
                    .await
                    .ok()
                    .flatten();
                Ok(json!({ "folder": folder }))
            }
            "open-folder" => {
                app.open_folder(None);
                Ok(json!({}))
            }
            _ => return error(404, "Not found"),
        };
        return match result {
            Ok(v) => Response { code: 200, content_type: "application/json", body: v.to_string().into_bytes() },
            Err(e) => error(400, &e),
        };
    }
    error(404, "Not found")
}

fn page(app: &App, key: &str) -> String {
    let data = json!({
        "key": key,
        "settings": app.current_settings(),
        "modes": MODES.iter().map(|(v, l, t)| json!({"value": v, "label": l, "text": t})).collect::<Vec<_>>(),
        "refresh": REFRESH_CHOICES.iter().map(|(v, l)| json!({"value": v, "label": l})).collect::<Vec<_>>(),
    });
    // </ can't end the script early once escaped
    let blob = data.to_string().replace("</", "<\\/");
    PAGE.replace("/*RMDRIVE_DATA*/null", &blob)
}
