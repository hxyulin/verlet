//! The HTTP side of the gateway: one request per connection and fixed routes.

use std::fmt::Write as _;
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::serve_assets::Assets;

/// Largest request line and headers. A browser sends well under 4 KiB.
const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const TEXT: &str = "text/plain; charset=utf-8";

/// Policy of a response that carries no page.
const NO_CONTENT_POLICY: &str = "default-src 'none'; frame-ancestors 'none'";

/// One exact browser origin, and the `Host` a request to it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Origin {
    /// `scheme://host`, with the port unless it is the scheme's default.
    text: String,
    /// Where the host starts in `text`.
    authority: usize,
}

impl Origin {
    /// Parse `--origin`. A browser sends the scheme and host in lowercase and
    /// omits a default port, so store that form.
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        const EXPECTED: &str =
            "expected an exact origin such as https://bench.example:8740, without a path";
        let text = text.to_ascii_lowercase();
        let (scheme, rest) = text.split_once("://").ok_or(EXPECTED)?;
        let default = match scheme {
            "http" => 80,
            "https" => 443,
            _ => return Err(EXPECTED),
        };
        let (host, port) = if rest.starts_with('[') {
            let end = rest.find(']').ok_or(EXPECTED)?;
            let (host, after) = rest.split_at(end + 1);
            let literal = &host[1..end];
            if literal.is_empty() || !literal.bytes().all(|c| c.is_ascii_hexdigit() || c == b':') {
                return Err(EXPECTED);
            }
            (host, after)
        } else {
            let end = rest.find(':').unwrap_or(rest.len());
            let (host, after) = rest.split_at(end);
            let label = |label: &str| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            };
            if !host.split('.').all(label) {
                return Err(EXPECTED);
            }
            (host, after)
        };
        let port = match port.strip_prefix(':') {
            None if port.is_empty() => default,
            Some(digits) if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) => {
                match digits.parse::<u16>() {
                    Ok(port) if port != 0 => port,
                    _ => return Err(EXPECTED),
                }
            }
            _ => return Err(EXPECTED),
        };
        let mut origin = format!("{scheme}://{host}");
        if port != default {
            let _ = write!(origin, ":{port}");
        }
        Ok(Self {
            text: origin,
            authority: scheme.len() + 3,
        })
    }

    /// The origin of a page this gateway serves on loopback.
    pub(super) fn loopback(host: &str, port: u16) -> Self {
        Self {
            text: format!("http://{host}:{port}"),
            authority: "http://".len(),
        }
    }

    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    /// The `Host` header of a request to this origin.
    fn authority(&self) -> &str {
        &self.text[self.authority..]
    }

    /// The WebSocket origin a page of this origin connects to.
    fn socket(&self) -> String {
        let scheme = if self.text.starts_with("https") {
            "wss"
        } else {
            "ws"
        };
        format!("{scheme}://{}", self.authority())
    }
}

/// A status line and a short reason for the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Refusal(u16, &'static str, &'static str);

impl Refusal {
    const BAD_REQUEST: Self = Self(400, "Bad Request", "malformed request");
    const FORBIDDEN: Self = Self(403, "Forbidden", "this origin may not open the session");
    const NOT_FOUND: Self = Self(404, "Not Found", "not found");
    const METHOD: Self = Self(405, "Method Not Allowed", "use GET");
    const MISDIRECTED: Self = Self(
        421,
        "Misdirected Request",
        "this host is not served here. Start verlet serve with --origin for a proxy",
    );
    const TOO_LARGE: Self = Self(431, "Request Header Fields Too Large", "request too large");

    #[cfg(test)]
    pub(super) fn status(self) -> u16 {
        self.0
    }
}

/// A parsed request line and headers.
#[derive(Debug)]
pub(super) struct Head {
    method: String,
    /// The path without a query.
    path: String,
    /// Names in lowercase.
    headers: Vec<(String, String)>,
    /// Bytes the client sent after the head.
    pub(super) rest: Vec<u8>,
}

impl Head {
    /// Read until the blank line that ends the headers.
    pub(super) async fn read(stream: &mut (impl AsyncRead + Unpin)) -> Result<Self, Refusal> {
        let mut bytes = Vec::with_capacity(1024);
        loop {
            if let Some(head) = Self::parse(&bytes)? {
                return Ok(head);
            }
            if bytes.len() >= MAX_HEAD {
                return Err(Refusal::TOO_LARGE);
            }
            let mut chunk = [0; 2048];
            let room = chunk.len().min(MAX_HEAD - bytes.len());
            match stream.read(&mut chunk[..room]).await {
                Ok(n) if n > 0 => bytes.extend_from_slice(&chunk[..n]),
                _ => return Err(Refusal::BAD_REQUEST),
            }
        }
    }

    /// `None` while the head is incomplete.
    fn parse(bytes: &[u8]) -> Result<Option<Self>, Refusal> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        let length = match request.parse(bytes) {
            Ok(httparse::Status::Complete(length)) => length,
            Ok(httparse::Status::Partial) => return Ok(None),
            Err(httparse::Error::TooManyHeaders) => return Err(Refusal::TOO_LARGE),
            Err(_) => return Err(Refusal::BAD_REQUEST),
        };
        let (Some(method), Some(target), Some(1)) = (request.method, request.path, request.version)
        else {
            return Err(Refusal::BAD_REQUEST);
        };
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let headers = request
            .headers
            .iter()
            .map(|header| {
                let value = std::str::from_utf8(header.value).map_err(|_| Refusal::BAD_REQUEST)?;
                Ok((header.name.to_ascii_lowercase(), value.trim().to_owned()))
            })
            .collect::<Result<_, Refusal>>()?;
        Ok(Some(Self {
            method: method.to_owned(),
            path: path.to_owned(),
            headers,
            rest: bytes[length..].to_vec(),
        }))
    }

    fn values<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The value of a header that must appear exactly once.
    fn single(&self, name: &str) -> Option<&str> {
        let mut values = self.values(name);
        values.next().filter(|_| values.next().is_none())
    }

    /// Hosts that a proxy reports it received the request for.
    fn forwarded(&self) -> impl Iterator<Item = String> + '_ {
        let listed = self
            .values("x-forwarded-host")
            .flat_map(|value| value.split(','));
        // RFC 7239: `for=192.0.2.1;host="bench.example:8740", for=...`.
        let standard = self
            .values("forwarded")
            .flat_map(|value| value.split([',', ';']))
            .filter_map(|pair| {
                let (key, value) = pair.split_once('=')?;
                key.trim().eq_ignore_ascii_case("host").then_some(value)
            });
        listed
            .chain(standard)
            .map(|host| host.trim().trim_matches('"').to_ascii_lowercase())
    }
}

/// One bundle file to send.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Page {
    name: &'static str,
    content_type: &'static str,
    /// `connect-src` entries for the page's own WebSocket.
    sockets: Vec<String>,
    /// A HEAD request gets the headers only.
    body: bool,
}

/// What to do with one request.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    Page(Page),
    /// Switch to WebSocket with this `Sec-WebSocket-Accept` value.
    Socket(String),
}

/// Check the host, then the path, then for `/ws` the origin and the upgrade.
pub(super) fn route(head: &Head, origins: &[Origin]) -> Result<Route, Refusal> {
    let host = head
        .single("host")
        .map(str::to_ascii_lowercase)
        .ok_or(Refusal::BAD_REQUEST)?;
    let serves = |host: &str| origins.iter().any(|origin| origin.authority() == host);
    if !serves(&host) {
        return Err(Refusal::MISDIRECTED);
    }
    // A proxy that rewrites Host names the public host here. Every host it
    // names needs its own --origin. The first is the one the browser used.
    let mut public = None;
    for forwarded in head.forwarded() {
        if !serves(&forwarded) {
            return Err(Refusal::MISDIRECTED);
        }
        public.get_or_insert(forwarded);
    }
    let host = public.unwrap_or(host);
    let host = host.as_str();
    let allowed = || {
        origins
            .iter()
            .filter(move |origin| origin.authority() == host)
    };

    let (name, content_type) = match head.path.as_str() {
        "/ws" => {
            if head.method != "GET" {
                return Err(Refusal::METHOD);
            }
            // A missing header, `null` and a list all fail the comparison.
            let origin = head.single("origin").ok_or(Refusal::FORBIDDEN)?;
            if !allowed().any(|allowed| allowed.as_str() == origin) {
                return Err(Refusal::FORBIDDEN);
            }
            let token = |name: &str, token: &str| {
                head.values(name)
                    .flat_map(|value| value.split(','))
                    .any(|part| part.trim().eq_ignore_ascii_case(token))
            };
            let key = head.single("sec-websocket-key").unwrap_or_default();
            if !token("upgrade", "websocket")
                || !token("connection", "upgrade")
                || head.single("sec-websocket-version") != Some("13")
                || key.len() != 24
            {
                return Err(Refusal::BAD_REQUEST);
            }
            return Ok(Route::Socket(derive_accept_key(key.as_bytes())));
        }
        "/" => ("live.html", HTML),
        "/replay" => ("index.html", HTML),
        "/live.js" => ("live.js", SCRIPT),
        "/viewer.js" => ("viewer.js", SCRIPT),
        "/verlet_web.js" => ("verlet_web.js", SCRIPT),
        "/verlet_web_bg.wasm" => ("verlet_web_bg.wasm", "application/wasm"),
        "/verlet.svg" => ("verlet.svg", "image/svg+xml"),
        "/example.mcap" => ("example.mcap", "application/octet-stream"),
        _ => return Err(Refusal::NOT_FOUND),
    };
    let body = match head.method.as_str() {
        "GET" => true,
        "HEAD" => false,
        _ => return Err(Refusal::METHOD),
    };
    Ok(Route::Page(Page {
        name,
        content_type,
        sockets: allowed().map(Origin::socket).collect(),
        body,
    }))
}

impl Page {
    /// Send the file with the policy of a viewer page.
    pub(super) async fn send(
        &self,
        stream: &mut (impl AsyncWrite + Unpin),
        assets: &Assets,
    ) -> io::Result<()> {
        let Some(bytes) = assets.get(self.name) else {
            return refuse(stream, Refusal::NOT_FOUND).await;
        };
        // The viewer compiles WebAssembly and the replay page has an inline style.
        let policy = format!(
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
             style-src 'self' 'unsafe-inline'; connect-src 'self' {}; frame-ancestors 'none'",
            self.sockets.join(" ")
        );
        let head = head("200 OK", self.content_type, bytes.len(), &policy, "");
        stream.write_all(head.as_bytes()).await?;
        if self.body {
            stream.write_all(bytes).await?;
        }
        stream.flush().await
    }
}

pub(super) async fn refuse(
    stream: &mut (impl AsyncWrite + Unpin),
    refusal: Refusal,
) -> io::Result<()> {
    let Refusal(code, phrase, reason) = refusal;
    let extra = if refusal == Refusal::METHOD {
        "Allow: GET, HEAD\r\n"
    } else {
        ""
    };
    let head = head(
        &format!("{code} {phrase}"),
        TEXT,
        reason.len() + 1,
        NO_CONTENT_POLICY,
        extra,
    );
    stream
        .write_all(format!("{head}{reason}\n").as_bytes())
        .await?;
    stream.flush().await
}

/// Accept the upgrade. The stream carries WebSocket frames from here on.
pub(super) async fn switch(stream: &mut (impl AsyncWrite + Unpin), accept: &str) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await
}

fn head(status: &str, content_type: &str, length: usize, policy: &str, extra: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\
         Connection: close\r\nContent-Security-Policy: {policy}\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n{extra}\r\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins() -> Vec<Origin> {
        vec![
            Origin::loopback("127.0.0.1", 8740),
            Origin::loopback("localhost", 8740),
            Origin::parse("https://bench.example:8740").unwrap(),
        ]
    }

    fn request(method: &str, path: &str, headers: &[(&str, &str)]) -> Result<Route, Refusal> {
        let mut text = format!("{method} {path} HTTP/1.1\r\n");
        for (name, value) in headers {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        text.push_str("\r\n");
        let head = Head::parse(text.as_bytes())?.expect("a complete head");
        route(&head, &origins())
    }

    fn upgrade<'a>(host: &'a str, origin: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("Host", host),
            ("Origin", origin),
            ("Upgrade", "websocket"),
            ("Connection", "keep-alive, Upgrade"),
            ("Sec-WebSocket-Version", "13"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ]
    }

    fn status(result: Result<Route, Refusal>) -> u16 {
        result.expect_err("expected a refusal").status()
    }

    fn page(result: Result<Route, Refusal>) -> Page {
        match result {
            Ok(Route::Page(page)) => page,
            other => panic!("expected a page, got {other:?}"),
        }
    }

    #[test]
    fn an_origin_is_one_scheme_host_and_port() {
        for (text, expected) in [
            ("https://bench.example:8740", "https://bench.example:8740"),
            ("HTTPS://Bench.Example:443", "https://bench.example"),
            ("http://127.0.0.1:9000", "http://127.0.0.1:9000"),
            ("http://localhost:80", "http://localhost"),
            ("http://[::1]:8740", "http://[::1]:8740"),
        ] {
            assert_eq!(Origin::parse(text).unwrap().as_str(), expected, "{text}");
        }
        let origin = Origin::parse("https://bench.example:8740").unwrap();
        assert_eq!(origin.authority(), "bench.example:8740");
        assert_eq!(origin.socket(), "wss://bench.example:8740");
        assert_eq!(
            Origin::loopback("127.0.0.1", 8740).socket(),
            "ws://127.0.0.1:8740"
        );
        for bad in [
            "",
            "null",
            "*",
            "bench.example:8740",
            "https://",
            "https://*",
            "https://*.example:8740",
            "https://bench.example:8740/",
            "https://bench.example/live",
            "https://user@bench.example",
            "https://bench.example:0",
            "https://bench.example:70000",
            "https://bench.example:",
            "https://bench..example",
            "https://[::1",
            "https://[]",
            "ws://bench.example",
            "file://bench",
        ] {
            assert!(Origin::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_fixed_files_have_routes() {
        let host = [("Host", "127.0.0.1:8740")];
        for (path, name, content_type) in [
            ("/", "live.html", HTML),
            ("/?from=link", "live.html", HTML),
            ("/replay", "index.html", HTML),
            ("/live.js", "live.js", SCRIPT),
            ("/viewer.js", "viewer.js", SCRIPT),
            ("/verlet_web.js", "verlet_web.js", SCRIPT),
            (
                "/verlet_web_bg.wasm",
                "verlet_web_bg.wasm",
                "application/wasm",
            ),
            ("/verlet.svg", "verlet.svg", "image/svg+xml"),
            ("/example.mcap", "example.mcap", "application/octet-stream"),
        ] {
            let expected = Route::Page(Page {
                name,
                content_type,
                sockets: vec!["ws://127.0.0.1:8740".into()],
                body: true,
            });
            assert_eq!(request("GET", path, &host), Ok(expected), "{path}");
        }
        assert!(matches!(
            request("HEAD", "/", &host),
            Ok(Route::Page(Page { body: false, .. }))
        ));
        for path in [
            "/live.html",
            "/index.html",
            "/replay/",
            "//",
            "/../live.js",
            "/%2e%2e/etc/passwd",
            "/etc/passwd",
            "/Cargo.toml",
            "/ws/",
            "*",
        ] {
            assert_eq!(status(request("GET", path, &host)), 404, "{path}");
        }
        assert_eq!(status(request("POST", "/", &host)), 405);
        assert_eq!(status(request("POST", "/ws", &host)), 405);
    }

    #[test]
    fn the_host_must_be_served_here() {
        for host in [
            "evil.example:8740",
            "127.0.0.1",
            "127.0.0.1:8741",
            "localhost",
            "bench.example",
            "bench.example:8740.evil.example",
            "",
        ] {
            assert_eq!(
                status(request("GET", "/", &[("Host", host)])),
                421,
                "{host}"
            );
        }
        assert_eq!(status(request("GET", "/", &[])), 400);
        let twice = [("Host", "127.0.0.1:8740"), ("Host", "localhost:8740")];
        assert_eq!(status(request("GET", "/", &twice)), 400);
        for host in ["127.0.0.1:8740", "LOCALHOST:8740", "bench.example:8740"] {
            assert!(request("GET", "/", &[("Host", host)]).is_ok(), "{host}");
        }
    }

    #[test]
    fn a_socket_needs_the_origin_of_its_host() {
        for (host, origin) in [
            ("127.0.0.1:8740", "http://127.0.0.1:8740"),
            ("localhost:8740", "http://localhost:8740"),
            ("bench.example:8740", "https://bench.example:8740"),
        ] {
            let route = request("GET", "/ws", &upgrade(host, origin));
            // The example key and answer of RFC 6455.
            assert_eq!(
                route,
                Ok(Route::Socket("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".into())),
                "{host}"
            );
        }
        for (host, origin) in [
            ("127.0.0.1:8740", "http://localhost:8740"),
            ("127.0.0.1:8740", "https://127.0.0.1:8740"),
            ("127.0.0.1:8740", "http://127.0.0.1:8741"),
            ("127.0.0.1:8740", "http://127.0.0.1"),
            ("127.0.0.1:8740", "http://127.0.0.1:8740/"),
            ("127.0.0.1:8740", "HTTP://127.0.0.1:8740"),
            ("127.0.0.1:8740", "https://bench.example:8740"),
            ("127.0.0.1:8740", "https://evil.example"),
            ("127.0.0.1:8740", "null"),
            ("127.0.0.1:8740", "*"),
            ("127.0.0.1:8740", ""),
            ("bench.example:8740", "http://bench.example:8740"),
            ("bench.example:8740", "http://127.0.0.1:8740"),
        ] {
            let result = request("GET", "/ws", &upgrade(host, origin));
            assert_eq!(status(result), 403, "{host} {origin}");
        }
        let mut missing = upgrade("127.0.0.1:8740", "");
        missing.remove(1);
        assert_eq!(status(request("GET", "/ws", &missing)), 403);
        let mut twice = upgrade("127.0.0.1:8740", "http://127.0.0.1:8740");
        twice.push(("Origin", "http://127.0.0.1:8740"));
        assert_eq!(status(request("GET", "/ws", &twice)), 403);
    }

    #[test]
    fn an_allowed_origin_still_needs_a_websocket_upgrade() {
        let good = upgrade("127.0.0.1:8740", "http://127.0.0.1:8740");
        for (drop, replacement) in [
            (2, None),
            (2, Some(("Upgrade", "h2c"))),
            (3, None),
            (3, Some(("Connection", "close"))),
            (4, Some(("Sec-WebSocket-Version", "8"))),
            (5, None),
            (5, Some(("Sec-WebSocket-Key", "short"))),
        ] {
            let mut headers = good.clone();
            headers.remove(drop);
            headers.extend(replacement);
            assert_eq!(status(request("GET", "/ws", &headers)), 400, "{drop}");
        }
    }

    #[test]
    fn a_forwarded_host_needs_its_own_origin() {
        let local = "http://127.0.0.1:8740";
        let public = "https://bench.example:8740";
        let with = |origin, name, value| {
            let mut headers = upgrade("127.0.0.1:8740", origin);
            headers.push((name, value));
            request("GET", "/ws", &headers)
        };
        // A proxy that rewrites Host reports the public one.
        assert!(with(public, "X-Forwarded-Host", "bench.example:8740").is_ok());
        assert!(
            with(
                public,
                "Forwarded",
                "for=192.0.2.1;host=\"Bench.Example:8740\""
            )
            .is_ok()
        );
        assert!(with(local, "Forwarded", "for=192.0.2.1;proto=https").is_ok());
        // The page of the public host cannot use the loopback origin, nor the reverse.
        assert_eq!(
            status(with(local, "X-Forwarded-Host", "bench.example:8740")),
            403
        );
        assert_eq!(
            status(with(public, "X-Forwarded-Host", "127.0.0.1:8740")),
            403
        );
        for (name, value) in [
            ("X-Forwarded-Host", "evil.example"),
            ("X-Forwarded-Host", "bench.example:8740, evil.example"),
            ("X-Forwarded-Host", ""),
            ("Forwarded", "host=evil.example"),
            ("Forwarded", "for=192.0.2.1, host=evil.example;proto=https"),
        ] {
            assert_eq!(status(with(public, name, value)), 421, "{value}");
            let headers = [("Host", "127.0.0.1:8740"), (name, value)];
            assert_eq!(status(request("GET", "/", &headers)), 421, "{value}");
        }
    }

    #[tokio::test]
    async fn a_head_is_bounded_and_keeps_what_follows_it() {
        let text = b"GET /ws HTTP/1.1\r\nHost: a\r\n\r\nframe";
        let head = Head::read(&mut &text[..]).await.unwrap();
        assert_eq!(head.path, "/ws");
        assert_eq!(head.rest, b"frame");

        for bad in [
            &b"GET / HTTP/1.0\r\nHost: a\r\n\r\n"[..],
            b"GET / HTTP/1.1\r\nHost: a\r\n",
            b"GET /\r\n\r\n",
            b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03",
            b"GET / HTTP/1.1\r\nHost: \xff\r\n\r\n",
        ] {
            let refusal = Head::read(&mut &bad[..]).await.unwrap_err();
            assert_eq!(refusal.status(), 400, "{bad:?}");
        }
        let mut long = b"GET / HTTP/1.1\r\nHost: a\r\nCookie: ".to_vec();
        long.resize(MAX_HEAD + 1, b'a');
        assert_eq!(Head::read(&mut &long[..]).await.unwrap_err().status(), 431);
        let mut many = b"GET / HTTP/1.1\r\n".to_vec();
        for _ in 0..=MAX_HEADERS {
            many.extend_from_slice(b"A: b\r\n");
        }
        many.extend_from_slice(b"\r\n");
        assert_eq!(Head::read(&mut &many[..]).await.unwrap_err().status(), 431);
    }

    #[tokio::test]
    async fn every_response_carries_the_policy_headers() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "live.html",
            "index.html",
            "viewer.js",
            "verlet.svg",
            "example.mcap",
            "verlet_web.js",
        ] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        std::fs::write(dir.path().join("live.js"), "verlet.session.v1").unwrap();
        std::fs::write(dir.path().join("verlet_web_bg.wasm"), b"\0asm").unwrap();
        let assets = Assets::load(Some(dir.path())).unwrap();

        let host = [("Host", "bench.example:8740")];
        let mut sent = Vec::new();
        let route = page(request("GET", "/", &host));
        route.send(&mut sent, &assets).await.unwrap();
        let text = String::from_utf8(sent).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert_eq!(body, "live.html");
        let lines: Vec<_> = head.split("\r\n").collect();
        assert_eq!(
            lines,
            [
                "HTTP/1.1 200 OK",
                "Content-Type: text/html; charset=utf-8",
                "Content-Length: 9",
                "Connection: close",
                "Content-Security-Policy: default-src 'self'; script-src 'self' \
                 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
                 connect-src 'self' wss://bench.example:8740; frame-ancestors 'none'",
                "X-Content-Type-Options: nosniff",
                "Referrer-Policy: no-referrer",
                "Cache-Control: no-store",
            ]
        );

        let mut sent = Vec::new();
        let route = page(request("HEAD", "/verlet_web_bg.wasm", &host));
        route.send(&mut sent, &assets).await.unwrap();
        let text = String::from_utf8(sent).unwrap();
        assert!(text.contains("Content-Type: application/wasm\r\nContent-Length: 4\r\n"));
        assert!(text.ends_with("\r\n\r\n"));

        let mut sent = Vec::new();
        refuse(&mut sent, Refusal::METHOD).await.unwrap();
        let text = String::from_utf8(sent).unwrap();
        assert!(text.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        for header in [
            "Content-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n",
            "X-Content-Type-Options: nosniff\r\n",
            "Referrer-Policy: no-referrer\r\n",
            "Cache-Control: no-store\r\n",
            "Allow: GET, HEAD\r\n",
        ] {
            assert!(text.contains(header), "{header}");
        }
    }
}
