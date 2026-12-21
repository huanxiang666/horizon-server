//! Minimal HTTP/1.1 over TLS for the panel: one request per connection, no async runtime.
//! The panel is a single-page app with a handful of JSON endpoints, so a thread per connection
//! is enough and keeps the binary small.

use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const MAX_HEADER_LINE: usize = 8 << 10;
const MAX_HEADERS: usize = 64;
/// Large enough for ordinary plugin/config uploads; the editor itself still caps text at 2 MB.
pub const MAX_BODY: usize = 128 << 20;
const MAX_CONNECTIONS: usize = 64;

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn param(&self, key: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == key).then(|| percent_decode(value))
        })
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        self.header("cookie")?.split(';').find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name).then(|| value.to_string())
        })
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    File { path: PathBuf, len: u64 },
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub cleanup: Option<PathBuf>,
}

impl Response {
    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self::text(status, "application/json; charset=utf-8", value.to_string())
    }

    pub fn error(status: u16, message: &str) -> Self {
        Self::json(status, &serde_json::json!({ "error": message }))
    }

    pub fn text(status: u16, content_type: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type,
            headers: Vec::new(),
            body: Body::Bytes(body.into().into_bytes()),
            cleanup: None,
        }
    }

    pub fn html(status: u16, body: impl Into<String>) -> Self {
        Self::text(status, "text/html; charset=utf-8", body)
    }

    pub fn bytes(status: u16, content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type,
            headers: Vec::new(),
            body: Body::Bytes(body),
            cleanup: None,
        }
    }

    pub fn file(status: u16, content_type: &'static str, path: PathBuf) -> Self {
        let len = std::fs::metadata(&path).map(|metadata| metadata.len()).unwrap_or(0);
        Self {
            status,
            content_type,
            headers: Vec::new(),
            body: Body::File { path, len },
            cleanup: None,
        }
    }

    pub fn temp_file(status: u16, content_type: &'static str, path: PathBuf) -> Self {
        let cleanup = Some(path.clone());
        let mut response = Self::file(status, content_type, path);
        response.cleanup = cleanup;
        response
    }

    pub fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Error",
    }
}

fn read_line(reader: &mut impl BufRead, line: &mut String) -> std::io::Result<usize> {
    let n = reader.by_ref().take(MAX_HEADER_LINE as u64 + 1).read_line(line)?;
    if n > MAX_HEADER_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "line too long",
        ));
    }
    Ok(n)
}

pub fn read_request(stream: &mut impl Read) -> Result<Request, Response> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if read_line(&mut reader, &mut line).map_err(|_| Response::error(400, "bad request"))? == 0 {
        return Err(Response::error(400, "empty request"));
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(Response::error(400, "malformed request line"));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if read_line(&mut reader, &mut line).map_err(|_| Response::error(400, "bad headers"))? == 0
            || line.trim().is_empty()
        {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(Response::error(400, "too many headers"));
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .map_or(Ok(0usize), |(_, value)| value.parse::<usize>())
        .map_err(|_| Response::error(400, "bad Content-Length"))?;
    if length > MAX_BODY {
        return Err(Response::error(413, "request body too large"));
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| Response::error(400, "short request body"))?;
    }
    Ok(Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
    })
}

pub fn write_response(out: &mut impl Write, response: &Response) -> std::io::Result<()> {
    let length = match &response.body {
        Body::Bytes(bytes) => bytes.len() as u64,
        Body::File { len, .. } => *len,
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        length
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let result = (|| -> std::io::Result<()> {
        out.write_all(head.as_bytes())?;
        match &response.body {
            Body::Bytes(bytes) => out.write_all(bytes)?,
            Body::File { path, len } => {
                let file = File::open(path)?;
                let mut file = file.take(*len);
                std::io::copy(&mut file, out)?;
            }
        }
        out.flush()
    })();
    if let Some(path) = &response.cleanup {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Serves the panel over TLS until the listener ends. The certificate config is read for each new
/// connection, so uploading a custom certificate takes effect without dropping the listener.
pub fn serve_tls(
    listener: TcpListener,
    tls: Arc<RwLock<Arc<ServerConfig>>>,
    handler: Arc<dyn Fn(&Request) -> Response + Send + Sync>,
) -> std::io::Result<()> {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming().flatten() {
        if open.load(Ordering::Acquire) >= MAX_CONNECTIONS {
            continue;
        }
        let open = open.clone();
        open.fetch_add(1, Ordering::AcqRel);
        let tls = tls.clone();
        let handler = handler.clone();
        let _ = std::thread::Builder::new()
            .name("panel-client".into())
            .spawn(move || {
                let _slot = Slot(open);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                let config = tls.read().unwrap_or_else(|p| p.into_inner()).clone();
                let Ok(connection) = ServerConnection::new(config) else {
                    return;
                };
                let mut tls = StreamOwned::new(connection, stream);
                let response = match read_request(&mut tls) {
                    Ok(request) => handler(&request),
                    Err(response) => response,
                };
                let _ = write_response(&mut tls, &response);
            });
    }
    Ok(())
}

struct Slot(Arc<AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_percent_decoded() {
        let request = Request {
            method: "GET".into(),
            path: "/api/files".into(),
            query: "path=%E6%9C%8D%E5%8A%A1%E5%99%A8%2Fserver.toml".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert_eq!(request.param("path").as_deref(), Some("服务器/server.toml"));
    }
}
