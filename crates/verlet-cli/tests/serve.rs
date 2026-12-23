//! Real `verlet serve` processes, reached over loopback HTTP and WebSocket.
//!
//! Every test uses its own daemon endpoint and an OS-assigned port. No test
//! opens a physical probe or listens beyond `127.0.0.1`.

#![cfg(feature = "mock")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream as StdStream;
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{WebSocketStream, client_async};
use verlet_daemon::pb::{self, reply, request};
use verlet_daemon::{Client, Endpoint, PROTOCOL};

static NEXT: AtomicU32 = AtomicU32::new(0);
const WAIT: Duration = Duration::from_secs(10);

/// One isolated daemon endpoint. The first attach starts its service.
struct Service {
    endpoint: String,
    /// A service this test started by hand.
    daemon: Option<Child>,
}

impl Service {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self {
            endpoint: format!("serve-{}-{n}", std::process::id()),
            daemon: None,
        }
    }

    /// A running service whose SWD attachments use a simulated core.
    fn with_fake_probes() -> Self {
        let mut service = Self::new();
        let daemon = service
            .command(&["daemon", "--idle-ms", "300", "--fake-probes"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("could not launch the service");
        service.daemon = Some(daemon);
        service.eventually("the service listens", Self::running);
        service
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_verlet"));
        command
            .env("VERLET_DAEMON_ENDPOINT", &self.endpoint)
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args)
            .output()
            .expect("could not launch verlet")
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).expect("CLI output must be UTF-8")
    }

    /// A typed failure on stderr, with nothing on stdout.
    fn error(&self, args: &[&str], exit: i32, code: &str) -> String {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let value: Value = serde_json::from_slice(&output.stderr).expect("typed error");
        assert_eq!(value["code"], code, "{args:?}: {value}");
        value["message"].as_str().expect("a message").to_owned()
    }

    fn sessions(&self) -> Vec<Value> {
        let listed: Value = serde_json::from_str(&self.success(&["sessions", "--json"])).unwrap();
        listed.as_array().expect("an array").clone()
    }

    /// Whether a service listens on this endpoint.
    fn running(&self) -> bool {
        matches!(
            Client::connect(&Endpoint::named(&*self.endpoint)),
            Ok(Some(_))
        )
    }

    fn eventually(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Service {
    /// Detach what is left, so the service goes idle and removes its endpoint.
    fn drop(&mut self) {
        if let Ok(output) = self.command(&["sessions", "--json"]).output()
            && let Ok(Value::Array(sessions)) = serde_json::from_slice(&output.stdout)
        {
            for session in sessions {
                if let Some(id) = session["session"].as_str() {
                    let _ = self.command(&["detach", id]).output();
                }
            }
        }
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}

/// A viewer bundle with the eight served files and one that is never served.
fn bundle() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "live.html",
        "index.html",
        "viewer.js",
        "verlet.svg",
        "example.mcap",
        "verlet_web.js",
    ] {
        std::fs::write(dir.path().join(name), format!("content of {name}")).unwrap();
    }
    std::fs::write(dir.path().join("live.js"), "// verlet.session.v1").unwrap();
    std::fs::write(dir.path().join("verlet_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
    std::fs::write(dir.path().join("private.txt"), "secret").unwrap();
    dir
}

/// One running `verlet serve`, started with `--port 0 --json`.
struct Serving {
    child: Option<Child>,
    _stdout: BufReader<ChildStdout>,
    _bundle: TempDir,
    port: u16,
    code: String,
    session: String,
}

impl Serving {
    /// `verlet <before> serve --port 0 --json --assets <bundle> <after>`.
    fn start(service: &Service, before: &[&str], after: &[&str]) -> Self {
        let bundle = bundle();
        let mut args = before.to_vec();
        args.extend(["serve", "--port", "0", "--json", "--assets"]);
        args.push(bundle.path().to_str().unwrap());
        args.extend(after);
        let mut child = service
            .command(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("could not launch verlet");
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        if stdout.read_line(&mut line).unwrap() == 0 {
            let output = child.wait_with_output().unwrap();
            panic!("serve printed nothing: {output:?}");
        }
        let row: Value = serde_json::from_str(&line).expect("one JSON line");
        let port = u16::try_from(row["port"].as_u64().unwrap()).unwrap();
        let url = row["url"].as_str().unwrap();
        let code = url
            .strip_prefix(&format!("http://127.0.0.1:{port}/#"))
            .unwrap_or_else(|| panic!("unexpected link {url}"));
        assert_eq!(code.len(), 32, "{url}");
        assert!(
            code.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
            "{url}"
        );
        assert_eq!(row["urls"][0], url);
        Self {
            child: Some(child),
            _stdout: stdout,
            _bundle: bundle,
            port,
            code: code.to_owned(),
            session: row["session"].as_str().unwrap().to_owned(),
        }
    }

    fn mock(service: &Service) -> Self {
        Self::start(service, &["--mock"], &[])
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    #[cfg(unix)]
    fn pid(&self) -> String {
        self.child.as_ref().unwrap().id().to_string()
    }

    /// Wait for the command to exit by itself. Returns its exit code and stderr.
    fn exit(&mut self) -> (Option<i32>, String) {
        let mut child = self.child.take().unwrap();
        let deadline = Instant::now() + WAIT;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                panic!("serve did not exit");
            }
            sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    /// End the command without giving it a chance to clean up.
    fn kill(&mut self) {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Whether anything still accepts connections on the port.
    fn listening(&self) -> bool {
        StdStream::connect(("127.0.0.1", self.port)).is_ok()
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(key, _)| key == name);
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} appears twice");
        value
    }
}

/// Send one request and read its response head and declared body.
fn http(port: u16, request: &str) -> Response {
    let mut stream = StdStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let status = line
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .unwrap_or_else(|| panic!("unexpected status line {line:?}"))
        .parse()
        .unwrap();
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        headers.push((name.to_ascii_lowercase(), value.to_owned()));
    }
    let mut response = Response {
        status,
        headers,
        body: Vec::new(),
    };
    if let Some(length) = response.header("content-length") {
        response.body = vec![0; length.parse().unwrap()];
        reader.read_exact(&mut response.body).unwrap();
        // The gateway serves one request per connection.
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    }
    response
}

fn get(port: u16, path: &str) -> Response {
    http(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    )
}

/// The status of a WebSocket upgrade with these `Host` and `Origin` values.
fn upgrade(port: u16, host: &str, origin: Option<&str>) -> u16 {
    let mut request = format!(
        "GET /ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
    );
    if let Some(origin) = origin {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    request.push_str("\r\n");
    http(port, &request).status
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

type Socket = WebSocketStream<TcpStream>;

/// Upgrade from the page's own origin, before any pairing.
async fn socket(serving: &Serving) -> Socket {
    let port = serving.port;
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/ws")
        .into_client_request()
        .unwrap();
    let origin = serving.origin().parse().unwrap();
    request.headers_mut().insert("Origin", origin);
    client_async(request, stream).await.unwrap().0
}

/// The close code the gateway ends this socket with.
async fn closed(socket: &mut Socket) -> u16 {
    loop {
        match timeout(WAIT, socket.next()).await.unwrap() {
            Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
            Some(Ok(Message::Binary(_))) => {}
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

/// A paired page that speaks `verlet.session.v1` and acknowledges what it reads.
struct Viewer {
    socket: Socket,
    /// Binary messages read on this socket.
    read: u64,
    acknowledging: bool,
    next: u64,
    /// Events and ends that arrived while waiting for a reply.
    events: Vec<pb::Message>,
}

impl Viewer {
    async fn pair(serving: &Serving) -> Self {
        let mut viewer = Self {
            socket: socket(serving).await,
            read: 0,
            acknowledging: true,
            next: 1,
            events: Vec::new(),
        };
        viewer.send(Message::text(serving.code.as_str())).await;
        let hello = pb::Hello {
            protocol: PROTOCOL.into(),
            build: "test".into(),
        };
        viewer
            .send(Message::Binary(hello.encode_to_vec().into()))
            .await;
        let welcome = pb::Welcome::decode(viewer.binary().await.as_slice()).unwrap();
        assert_eq!(welcome.protocol, PROTOCOL);
        // The served session belongs to the daemon instance that answers.
        assert!(serving.session.starts_with(&welcome.instance));
        viewer
    }

    async fn send(&mut self, message: Message) {
        self.socket.send(message).await.unwrap();
    }

    /// The next binary message, acknowledged unless this viewer has stalled.
    async fn binary(&mut self) -> Vec<u8> {
        let message = timeout(WAIT, self.socket.next()).await.unwrap();
        let Some(Ok(Message::Binary(bytes))) = message else {
            panic!("expected a binary message, got {message:?}");
        };
        self.read += 1;
        if self.acknowledging {
            self.send(Message::text(format!("ack {}", self.read))).await;
        }
        bytes.to_vec()
    }

    async fn message(&mut self) -> pb::Message {
        pb::Message::decode(self.binary().await.as_slice()).unwrap()
    }

    /// Send one request and wait for its reply.
    async fn call(&mut self, body: request::Body) -> reply::Body {
        let id = self.next;
        self.next += 1;
        let request = pb::Request {
            id,
            body: Some(body),
        };
        self.send(Message::Binary(request.encode_to_vec().into()))
            .await;
        loop {
            let message = self.message().await;
            match message.body {
                Some(pb::message::Body::Reply(reply)) if reply.id == id => {
                    return reply.body.expect("a reply body");
                }
                _ => self.events.push(message),
            }
        }
    }

    /// The code of the failure that answers this request.
    async fn refused(&mut self, body: request::Body) -> String {
        match self.call(body).await {
            reply::Body::Error(failure) => failure.code,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// Open the served session with an empty request.
    async fn open(&mut self) -> u64 {
        self.open_target("sim-1").await
    }

    async fn open_target(&mut self, target: &str) -> u64 {
        match self.call(request::Body::Open(pb::Open::default())).await {
            reply::Body::Opened(opened) => {
                assert_eq!(opened.target.expect("a target").id, target);
                opened.handle
            }
            other => panic!("expected an open handle, got {other:?}"),
        }
    }

    /// Watch the 1 kHz motor telemetry.
    async fn watch(&mut self, handle: u64) -> u64 {
        let watch = pb::Watch {
            handle,
            capability: "motor.state".into(),
            selection: Vec::new(),
            rate_hz: 1000,
            binding: Some("telemetry".into()),
            clock: None,
        };
        match self.call(request::Body::Watch(watch)).await {
            reply::Body::Watching(watching) => watching.watch,
            other => panic!("expected a watch, got {other:?}"),
        }
    }

    /// The frames of the next message, which must carry events.
    async fn frames(&mut self) -> Vec<verlet_recording::wire::Frame> {
        match self.message().await.body {
            Some(pb::message::Body::Events(events)) => events.frames,
            other => panic!("expected events, got {other:?}"),
        }
    }
}

fn gap(frame: &verlet_recording::wire::Frame) -> Option<&str> {
    match &frame.body {
        Some(verlet_recording::wire::Body::Gap(gap)) => Some(&gap.code),
        _ => None,
    }
}

#[test]
fn serve_prints_one_json_line_and_serves_only_the_bundle() {
    let service = Service::new();
    let serving = Serving::mock(&service);
    let port = serving.port;

    for (path, name, content_type) in [
        ("/", "live.html", "text/html; charset=utf-8"),
        ("/replay", "index.html", "text/html; charset=utf-8"),
        ("/viewer.js", "viewer.js", "text/javascript; charset=utf-8"),
        (
            "/verlet_web.js",
            "verlet_web.js",
            "text/javascript; charset=utf-8",
        ),
        ("/verlet.svg", "verlet.svg", "image/svg+xml"),
        ("/example.mcap", "example.mcap", "application/octet-stream"),
    ] {
        let response = get(port, path);
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(
            response.header("content-type"),
            Some(content_type),
            "{path}"
        );
        assert_eq!(response.body, format!("content of {name}").as_bytes());
    }
    let script = get(port, "/live.js");
    assert_eq!(script.body, b"// verlet.session.v1");
    let wasm = get(port, "/verlet_web_bg.wasm");
    assert_eq!(wasm.header("content-type"), Some("application/wasm"));
    assert_eq!(wasm.body, b"\0asm\x01\0\0\0");

    let page = get(port, "/");
    let policy = page.header("content-security-policy").unwrap();
    assert!(policy.starts_with("default-src 'self'; "), "{policy}");
    assert!(policy.contains("script-src 'self' 'wasm-unsafe-eval';"));
    assert!(policy.contains(&format!("connect-src 'self' ws://127.0.0.1:{port};")));
    assert!(policy.ends_with("frame-ancestors 'none'"), "{policy}");
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert_eq!(page.header("set-cookie"), None);
    // Neither the code nor the session leaves through a page.
    for response in [&page, &script] {
        let text = String::from_utf8_lossy(&response.body);
        assert!(!text.contains(&serving.code) && !text.contains(&serving.session));
    }

    // The bundle directory holds this file, and the working directory the manifest.
    for path in [
        "/private.txt",
        "/live.html",
        "/index.html",
        "/Cargo.toml",
        "/../private.txt",
        "/%2e%2e/private.txt",
        "/replay/../private.txt",
        "//private.txt",
    ] {
        let response = get(port, path);
        assert_eq!(response.status, 404, "{path}");
        assert!(!response.body.windows(6).any(|part| part == b"secret"));
        assert_eq!(response.header("cache-control"), Some("no-store"));
    }
    let post = format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(http(port, &post).status, 405);

    // A name that resolves to loopback is not this gateway's host.
    for host in ["evil.example", "127.0.0.1", "0.0.0.0:8740"] {
        let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n");
        assert_eq!(http(port, &request).status, 421, "{host}");
    }
    let request = format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n");
    assert_eq!(http(port, &request).status, 200);
}

#[test]
fn a_socket_needs_an_allowed_origin_and_then_the_code() {
    let service = Service::new();
    let serving = Serving::start(
        &service,
        &["--mock"],
        &["--origin", "https://bench.example:8740"],
    );
    let port = serving.port;
    let local = format!("127.0.0.1:{port}");
    let page = serving.origin();

    assert_eq!(upgrade(port, &local, Some(&page)), 101);
    assert_eq!(
        upgrade(
            port,
            &format!("localhost:{port}"),
            Some(&format!("http://localhost:{port}"))
        ),
        101
    );
    let proxied = "https://bench.example:8740";
    assert_eq!(upgrade(port, "bench.example:8740", Some(proxied)), 101);
    for (host, origin) in [
        (local.as_str(), None),
        (&local, Some("null")),
        (&local, Some("https://evil.example")),
        (&local, Some(proxied)),
        (&local, Some("http://127.0.0.1")),
        (&local, Some("http://127.0.0.1:1")),
        ("bench.example:8740", Some(page.as_str())),
        ("bench.example:8740", Some("http://bench.example:8740")),
    ] {
        assert_eq!(upgrade(port, host, origin), 403, "{host} {origin:?}");
    }
    assert_eq!(upgrade(port, "evil.example", Some(&page)), 421);
    assert_eq!(upgrade(port, "bench.example", Some(proxied)), 421);

    block_on(async {
        // A wrong code and a late one both end with the pairing close code.
        let mut wrong = socket(&serving).await;
        let guess = "0".repeat(32);
        wrong.send(Message::text(guess)).await.unwrap();
        assert_eq!(closed(&mut wrong).await, 4001);
        let mut late = socket(&serving).await;
        let started = Instant::now();
        assert_eq!(closed(&mut late).await, 4001);
        assert!(started.elapsed() >= Duration::from_millis(1900));

        let mut viewer = Viewer::pair(&serving).await;
        let handle = viewer.open().await;

        // Reads of the served session pass.
        let catalog = pb::GetCatalog {
            handle,
            offset: Some(0),
            include_can: false,
        };
        let reply::Body::Catalog(catalog) = viewer.call(request::Body::Catalog(catalog)).await
        else {
            panic!("expected a catalog");
        };
        assert!(catalog.capabilities.iter().any(|c| c.id == "motor.state"));
        let read = pb::Read {
            handle,
            capability: "sim.counter".into(),
            selection: Vec::new(),
        };
        let reply::Body::Readings(readings) = viewer.call(request::Body::Read(read)).await else {
            panic!("expected a reading");
        };
        assert_eq!(readings.items[0].capability, "sim.counter");
        let status = pb::GetDiagnostics { handle };
        assert!(matches!(
            viewer.call(request::Body::Status(status)).await,
            reply::Body::Status(_)
        ));
        let watch = viewer.watch(handle).await;
        let frames = viewer.frames().await;
        assert!(!frames.is_empty());
        let unwatch = pb::Unwatch { watch };
        viewer.call(request::Body::Unwatch(unwatch)).await;

        // Everything else is refused, whatever handle or session it names.
        let call = pb::Call {
            handle,
            capability: "motor.config".into(),
            input: None,
        };
        let served = pb::SessionRef {
            instance: serving.session.rsplit_once('-').unwrap().0.to_owned(),
            number: serving.session.rsplit_once('-').unwrap().1.parse().unwrap(),
        };
        let other = pb::SessionRef {
            number: served.number + 1,
            ..served.clone()
        };
        for body in [
            request::Body::Write(call.clone()),
            request::Body::Invoke(call),
            request::Body::Sessions(pb::Sessions {}),
            request::Body::Journal(pb::OpenJournal { handle }),
            request::Body::Detach(pb::Detach {
                session: Some(served.clone()),
                token: Vec::new(),
            }),
            request::Body::Attach(pb::Attach {
                access: "user".into(),
                keep: true,
                target: Some(pb::attach::Target::Mock(pb::Mock {
                    name: "demo".into(),
                })),
            }),
            request::Body::StartRecording(pb::StartRecording {
                handle,
                file: "/tmp/browser.mcap".into(),
                count: None,
                streams: Vec::new(),
            }),
            request::Body::Open(pb::Open {
                session: Some(other),
                token: Vec::new(),
            }),
            request::Body::Open(pb::Open {
                session: Some(served.clone()),
                token: vec![0; 16],
            }),
        ] {
            assert_eq!(
                viewer.refused(body.clone()).await,
                "permission_denied",
                "{body:?}"
            );
        }
        // Naming the served session is the same as the empty open.
        let named = pb::Open {
            session: Some(served),
            token: Vec::new(),
        };
        assert!(matches!(
            viewer.call(request::Body::Open(named)).await,
            reply::Body::Opened(_)
        ));

        // A handle of this socket means nothing on another one.
        let mut second = Viewer::pair(&serving).await;
        let foreign = pb::GetDiagnostics { handle };
        assert_ne!(
            second.refused(request::Body::Status(foreign)).await,
            "permission_denied"
        );
    });

    // The refused attach and detach changed nothing.
    let sessions = service.sessions();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0]["session"], serving.session.as_str());
}

#[test]
fn a_stalled_viewer_is_bounded_and_does_not_slow_another() {
    let service = Service::new();
    let serving = Serving::mock(&service);
    block_on(async {
        let mut stalled = Viewer::pair(&serving).await;
        let handle = stalled.open().await;
        // Fill the stalled connection with 16,384 frames across 32 readers.
        // A mock tick can take a full Windows timer interval, so use fan-out
        // rather than waiting for thousands of ticks before the stall timeout.
        const READERS: usize = 32;
        const TICKS: u64 = 512;
        for _ in 0..READERS {
            stalled.watch(handle).await;
        }
        // Without acknowledgements exactly one window of messages arrives.
        stalled.acknowledging = false;
        for _ in 0..32 {
            stalled.binary().await;
        }

        // Measure the 1 kHz stream on the mock's clock. Host scheduling varies
        // across runners. Keep the deadline below the gateway's 30 s stall limit.
        let mut healthy = Viewer::pair(&serving).await;
        let handle = healthy.open().await;
        healthy.watch(handle).await;
        let mut samples = 0;
        let mut first = None;
        let deadline = tokio::time::sleep(Duration::from_secs(20));
        tokio::pin!(deadline);
        while samples < TICKS {
            tokio::select! {
                message = stalled.socket.next() => panic!("past the 32-message window: {message:?}"),
                () = &mut deadline => panic!("healthy viewer stalled at {samples} samples"),
                frames = healthy.frames() => {
                    for frame in frames {
                        assert_eq!(gap(&frame), None, "the healthy viewer lost data");
                        let start = *first.get_or_insert(frame.source_time_us);
                        assert_eq!(frame.source_time_us, start + samples * 1000);
                        samples += 1;
                    }
                }
            }
        }

        // On resuming, the stalled viewer reads its backlog and then the hole.
        stalled.acknowledging = true;
        stalled
            .send(Message::text(format!("ack {}", stalled.read)))
            .await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "no gap after the stall");
            let frames = stalled.frames().await;
            if let Some(code) = frames.iter().find_map(gap) {
                assert_eq!(code, "buffer_overrun");
                break;
            }
        }
        // It then follows the live data again.
        for _ in 0..50 {
            stalled.frames().await;
        }
    });
}

#[test]
fn an_attached_session_ends_with_the_command() {
    let service = Service::new();
    let mut serving = Serving::mock(&service);
    let sessions = service.sessions();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0]["session"], serving.session.as_str());
    assert_eq!(sessions[0]["target"], "sim-1");
    assert_eq!(sessions[0]["access"], "user");
    assert_eq!(sessions[0]["keep"], false);
    // Other clients of the same user share it.
    let id = serving.session.clone();
    service.success(&["read", "sim.counter", "--session", &id]);

    // A crash leaves nothing behind.
    serving.kill();
    assert!(!serving.listening());
    service.eventually("the session detaches", |s| s.sessions().is_empty());

    // A second run on the same service has a new session and a new code.
    let again = Serving::mock(&service);
    assert_ne!(again.session, id);
    assert_ne!(again.code, serving.code);
}

#[test]
fn a_probe_layout_attaches_and_serves_like_the_mock() {
    let service = Service::with_fake_probes();
    let layout = [
        "--chip",
        "STM32H723VG",
        "--target",
        "bench",
        "--probe",
        "1209:4853:serve-swd",
        "--memory",
        "drive.flags:u32:0x24000004",
    ];
    let mut serving = Serving::start(&service, &layout, &[]);
    let sessions = service.sessions();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0]["session"], serving.session.as_str());
    assert_eq!(sessions[0]["target"], "bench");
    assert_eq!(sessions[0]["transport"], "swd");
    assert_eq!(sessions[0]["keep"], false);

    block_on(async {
        let mut viewer = Viewer::pair(&serving).await;
        let handle = viewer.open_target("bench").await;
        let read = pb::Read {
            handle,
            capability: "drive.flags".into(),
            selection: Vec::new(),
        };
        let reply::Body::Readings(readings) = viewer.call(request::Body::Read(read)).await else {
            panic!("expected a reading");
        };
        assert_eq!(readings.items[0].capability, "drive.flags");
        // A browser cannot extend the layout.
        let add = pb::AddProbeSignals {
            handle,
            ..Default::default()
        };
        let refused = viewer.refused(request::Body::AddProbeSignals(add)).await;
        assert_eq!(refused, "permission_denied");
    });
    serving.kill();
    service.eventually("the session detaches", |s| s.sessions().is_empty());
}

#[cfg(unix)]
#[test]
fn a_termination_signal_closes_sockets_and_exits_cleanly() {
    let service = Service::new();
    let mut serving = Serving::mock(&service);
    block_on(async {
        let mut viewer = Viewer::pair(&serving).await;
        viewer.open().await;
        let signal = Command::new("kill")
            .args(["-TERM", &serving.pid()])
            .status()
            .unwrap();
        assert!(signal.success());
        // 1001: the gateway is going away.
        assert_eq!(closed(&mut viewer.socket).await, 1001);
    });
    let (code, stderr) = serving.exit();
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(!serving.listening());
    service.eventually("the session detaches", |s| s.sessions().is_empty());
}

#[test]
fn a_kept_session_outlives_the_command_and_its_end_stops_the_command() {
    let service = Service::new();
    let id = service.success(&["--mock", "attach"]).trim_end().to_owned();

    let mut first = Serving::start(&service, &[], &["--session", &id]);
    assert_eq!(first.session, id);
    assert_eq!(get(first.port, "/").status, 200);
    first.kill();
    let sessions = service.sessions();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0]["keep"], true);

    // The link of the first run is gone. A new run has a new code.
    let mut second = Serving::start(&service, &[], &["--session", &id]);
    assert_ne!(second.code, first.code);
    block_on(async {
        let mut stale = socket(&second).await;
        stale
            .send(Message::text(first.code.as_str()))
            .await
            .unwrap();
        assert_eq!(closed(&mut stale).await, 4001);

        let mut viewer = Viewer::pair(&second).await;
        let handle = viewer.open().await;
        viewer.watch(handle).await;
        viewer.frames().await;

        // Detaching ends the watch, then the socket, then the command.
        service.success(&["detach", &id]);
        loop {
            let message = timeout(WAIT, viewer.socket.next()).await.unwrap();
            match message {
                Some(Ok(Message::Binary(_))) => {}
                Some(Ok(Message::Close(Some(frame)))) => {
                    assert_eq!(u16::from(frame.code), 1001);
                    break;
                }
                other => panic!("expected the socket to close, got {other:?}"),
            }
        }
    });
    let (code, stderr) = second.exit();
    assert_eq!(code, Some(1), "{stderr}");
    let error: Value = serde_json::from_str(&stderr).expect("a typed error");
    assert_eq!(error["code"], "disconnected", "{error}");
    assert!(!second.listening());
}

#[test]
fn serve_fails_before_it_attaches_or_listens() {
    let service = Service::new();
    let assets = bundle();
    let dir = assets.path().to_str().unwrap();

    // A taken port. Nothing attaches and no service starts.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let args = [
        "--mock", "serve", "--json", "--assets", dir, "--port", &port,
    ];
    let message = service.error(&args, 1, "io_error");
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(!service.running());

    // A bundle without the viewer, before the port is opened.
    let empty = tempfile::tempdir().unwrap();
    let missing = empty.path().to_str().unwrap();
    let args = [
        "--mock", "serve", "--json", "--port", "0", "--assets", missing,
    ];
    service.error(&args, 1, "io_error");
    assert!(!service.running());

    // Neither a session nor a target, and both at once.
    service.error(
        &["serve", "--json", "--assets", dir],
        2,
        "invalid_arguments",
    );
    let id = "00000000-0000-0000-0000-000000000007-1";
    service.error(
        &[
            "--mock",
            "serve",
            "--json",
            "--assets",
            dir,
            "--session",
            id,
        ],
        2,
        "invalid_arguments",
    );
    for origin in ["*", "null", "https://bench.example/", "bench.example"] {
        let args = [
            "--mock", "serve", "--json", "--assets", dir, "--origin", origin,
        ];
        service.error(&args, 2, "invalid_arguments");
    }

    // A session that no running service holds.
    let args = [
        "serve",
        "--json",
        "--port",
        "0",
        "--assets",
        dir,
        "--session",
        id,
    ];
    service.error(&args, 1, "unknown_session");
    assert!(!service.running());
}

#[test]
fn the_text_output_names_the_session_and_one_link() {
    let service = Service::new();
    let assets = bundle();
    let mut child = service
        .command(&["--mock", "serve", "--port", "0", "--assets"])
        .arg(assets.path())
        .args(["--origin", "https://bench.example:8740"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut line = || lines.next().expect("another line").unwrap();
    let first = line();
    let id = service.sessions()[0]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(first, format!("Serving sim-1 read-only (session {id})"));
    let local = line();
    let (origin, code) = local.trim_start().split_once("/#").expect("a paired link");
    assert!(origin.starts_with("http://127.0.0.1:"), "{local}");
    assert_eq!(line(), format!("  https://bench.example:8740/#{code}"));
    assert_eq!(
        line(),
        "The link works until this command exits. Press Ctrl-C to stop."
    );
    child.kill().unwrap();
    child.wait().unwrap();
}
