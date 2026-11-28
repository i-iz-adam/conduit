//! A tiny in-process GitHub for tests: real sockets, routed by method and path prefix, with every request recorded
//! (method, target, lower-cased headers, body) so tests can assert on what actually went over the wire.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// Path and query, exactly as sent.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub fn json(status: u16, body: serde_json::Value) -> Reply {
    Reply { status, headers: vec![("content-type".into(), "application/json".into())], body: body.to_string() }
}

impl Reply {
    pub fn with(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_lowercase(), v.to_string()));
        self
    }
}

pub struct Route {
    pub method: &'static str,
    pub prefix: String,
    /// Served in order, one per matching request; the last one repeats.
    pub replies: Vec<Reply>,
}

pub fn route(method: &'static str, prefix: &str, replies: Vec<Reply>) -> Route {
    Route { method, prefix: prefix.to_string(), replies }
}

pub struct FakeGithub {
    pub base_url: String,
    pub requests: Arc<Mutex<Vec<Req>>>,
}

impl FakeGithub {
    pub fn recorded(&self) -> Vec<Req> {
        self.requests.lock().unwrap().clone()
    }
    pub fn count(&self, method: &str, prefix: &str) -> usize {
        self.recorded().iter().filter(|r| r.method == method && r.target.starts_with(prefix)).count()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

pub async fn serve(routes: Vec<Route>) -> FakeGithub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::<Req>::new()));
    let hits = Arc::new(Mutex::new(vec![0usize; routes.len()]));
    let routes = Arc::new(routes);
    let reqs = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let (routes, hits, reqs) = (routes.clone(), hits.clone(), reqs.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let (head_end, content_len) = loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(h) = find(&buf, b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..h]).to_lowercase();
                        let len = head.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        if buf.len() >= h + 4 + len {
                            break (h, len);
                        }
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.lines();
                let first = lines.next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
                let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect();
                let body = String::from_utf8_lossy(&buf[head_end + 4..head_end + 4 + content_len]).into_owned();
                reqs.lock().unwrap().push(Req { method: method.clone(), target: target.clone(), headers, body });

                let reply = routes.iter().enumerate().find(|(_, r)| r.method == method && target.starts_with(&r.prefix)).map(|(i, r)| {
                    let mut h = hits.lock().unwrap();
                    let n = h[i];
                    h[i] += 1;
                    r.replies[n.min(r.replies.len() - 1)].clone()
                });
                let reply = reply.unwrap_or_else(|| json(404, serde_json::json!({ "message": format!("no fake route for {method} {target}") })));
                let mut out = format!("HTTP/1.1 {} {}\r\nconnection: close\r\ncontent-length: {}\r\n", reply.status, reason(reply.status), reply.body.len());
                for (k, v) in &reply.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                out.push_str(&reply.body);
                let _ = sock.write_all(out.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    FakeGithub { base_url: format!("http://{addr}"), requests }
}
