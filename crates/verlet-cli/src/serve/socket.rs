//! One browser socket, paired with one daemon connection.
//!
//! The browser sends the pairing code as text, then one `verlet.session.v1`
//! message per binary WebSocket message. It reports how many binary messages
//! it has processed with `ack N` in text. Those counts stop here.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};
use verlet_daemon::{PROTOCOL, SessionId, pb, relay};

use super::filter::{self, Verdict};

/// Paired browser sockets served at once.
pub(super) const MAX_VIEWERS: usize = 4;
/// Binary messages one browser may leave unacknowledged.
const MAX_UNACKED: usize = 32;
/// Their total size. One larger message may still go out alone.
const MAX_OUTSTANDING: usize = relay::MAX_MESSAGE;
/// Refusals that wait for room. A page that collects more is not reading.
const MAX_REFUSALS: usize = 8;
/// How long the browser has to send the code after the upgrade.
const PAIRING: Duration = Duration::from_secs(2);
/// How long each step of the session handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(2);
/// How long a full window may wait for an acknowledgement.
pub(super) const STALL: Duration = Duration::from_secs(30);
/// How long a socket gets to finish its closing handshake.
pub(super) const CLOSING: Duration = Duration::from_secs(1);
/// Close code of a failed pairing. The page forgets its stored code.
const UNPAIRED: u16 = 4001;

/// 128 random bits as 32 lowercase hexadecimal digits.
pub(super) struct Code([u8; 32]);

impl Code {
    pub(super) fn new() -> io::Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random)
            .map_err(|_| io::Error::other("no random source for a pairing code"))?;
        let mut digits = [0; 32];
        for (pair, byte) in digits.as_chunks_mut::<2>().0.iter_mut().zip(random) {
            pair[0] = b"0123456789abcdef"[usize::from(byte >> 4)];
            pair[1] = b"0123456789abcdef"[usize::from(byte & 15)];
        }
        Ok(Self(digits))
    }

    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("hexadecimal digits")
    }

    /// Compare every digit, so the time does not show where a guess differs.
    fn matches(&self, guess: &[u8]) -> bool {
        if guess.len() != self.0.len() {
            return false;
        }
        let mut difference = 0;
        for (digit, guessed) in self.0.iter().zip(guess) {
            difference |= digit ^ guessed;
        }
        std::hint::black_box(difference) == 0
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(..)")
    }
}

/// What one socket needs from the gateway.
#[derive(Debug)]
pub(super) struct Rules {
    pub(super) code: Code,
    /// The only session an `Open` reaches.
    pub(super) session: SessionId,
    pub(super) viewers: Arc<Semaphore>,
    pub(super) stall: Duration,
}

/// Requests keep the size limit of the local protocol, also across fragments.
pub(super) fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(relay::MAX_REQUEST))
        .max_frame_size(Some(relay::MAX_REQUEST))
}

/// The binary messages sent to one browser and not yet acknowledged.
#[derive(Debug, Default)]
struct Window {
    sent: u64,
    acknowledged: u64,
    /// One entry per unacknowledged message, oldest first.
    sizes: VecDeque<usize>,
    bytes: usize,
}

impl Window {
    fn has_room(&self, length: usize) -> bool {
        self.sizes.len() < MAX_UNACKED
            && (self.sizes.is_empty() || self.bytes + length <= MAX_OUTSTANDING)
    }

    fn record(&mut self, length: usize) {
        self.sent += 1;
        self.sizes.push_back(length);
        self.bytes += length;
    }

    /// Whether the count advanced. `None` for a count that decreases or
    /// exceeds the number sent.
    fn acknowledge(&mut self, count: u64) -> Option<bool> {
        if count < self.acknowledged || count > self.sent {
            return None;
        }
        let advanced = count > self.acknowledged;
        while self.acknowledged < count {
            self.bytes -= self.sizes.pop_front().expect("one size per message");
            self.acknowledged += 1;
        }
        Some(advanced)
    }
}

/// `ack N` with a plain decimal count.
fn acknowledgement(text: &str) -> Option<u64> {
    let digits = text.strip_prefix("ack ")?;
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Why the gateway closes a socket. `None` if the browser closed it or it failed.
type End = Option<(CloseCode, &'static str)>;

/// Serve one upgraded socket until either side ends it.
pub(super) async fn run<S, F>(
    mut socket: WebSocketStream<S>,
    rules: &Rules,
    connect: impl FnOnce() -> F,
    mut shutdown: watch::Receiver<bool>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
    F: Future<Output = io::Result<(relay::Requests, relay::Messages)>>,
{
    let end = relay(&mut socket, rules, connect, &mut shutdown).await;
    let _ = timeout(CLOSING, async {
        if let Some((code, reason)) = end {
            let reason = reason.into();
            socket.close(Some(CloseFrame { code, reason })).await?;
        }
        // Reading sends a queued close reply and waits for the peer's.
        while let Some(Ok(_)) = socket.next().await {}
        Ok::<_, SocketError>(())
    })
    .await;
}

async fn relay<S, F>(
    socket: &mut WebSocketStream<S>,
    rules: &Rules,
    connect: impl FnOnce() -> F,
    shutdown: &mut watch::Receiver<bool>,
) -> End
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: Future<Output = io::Result<(relay::Requests, relay::Messages)>>,
{
    // Pair before anything reaches the daemon.
    let paired = matches!(
        timeout(PAIRING, socket.next()).await,
        Ok(Some(Ok(Message::Text(code)))) if rules.code.matches(code.as_bytes())
    );
    if !paired {
        return Some((CloseCode::Library(UNPAIRED), "pairing failed"));
    }
    let Ok(_viewer) = Arc::clone(&rules.viewers).try_acquire_owned() else {
        return Some((CloseCode::Again, "four viewers are already connected"));
    };

    // The page speaks first, as a local client does.
    let malformed = Some((CloseCode::Protocol, "expected a session hello"));
    let hello = match timeout(HANDSHAKE, socket.next()).await {
        Ok(Some(Ok(Message::Binary(bytes)))) if bytes.len() <= relay::MAX_HELLO => bytes,
        _ => return malformed,
    };
    let Ok(pb::Hello { protocol, build }) = pb::Hello::decode(hello) else {
        return malformed;
    };
    let unavailable = Some((CloseCode::Error, "the session service is unavailable"));
    let Ok(Ok((mut requests, mut messages))) = timeout(HANDSHAKE, connect()).await else {
        return unavailable;
    };
    let mut matched = protocol == PROTOCOL;
    let welcome = timeout(HANDSHAKE, async {
        requests.hello(&pb::Hello { protocol, build }).await?;
        messages.next().await
    });
    let Ok(Ok(Some(welcome))) = welcome.await else {
        return unavailable;
    };
    matched &= pb::Welcome::decode(welcome.as_slice()).is_ok_and(|w| w.protocol == PROTOCOL);
    let mut window = Window::default();
    window.record(welcome.len());
    if !send(socket, welcome, rules.stall).await {
        return None;
    }
    if !matched {
        return Some((CloseCode::Protocol, "protocol version mismatch"));
    }

    let closed = Some((CloseCode::Away, "the session connection closed"));
    // One daemon message beyond the window, so the daemon is not read further.
    let mut held: Option<Vec<u8>> = None;
    let mut refusals: VecDeque<Vec<u8>> = VecDeque::new();
    let mut deadline: Option<Instant> = None;
    loop {
        loop {
            let refusal = refusals.front().map(Vec::len);
            let Some(length) = refusal.or(held.as_ref().map(Vec::len)) else {
                break;
            };
            if !window.has_room(length) {
                break;
            }
            let bytes = match refusal {
                Some(_) => refusals.pop_front(),
                None => held.take(),
            };
            window.record(length);
            if !send(socket, bytes.expect("checked above"), rules.stall).await {
                return None;
            }
        }
        if held.is_none() && refusals.is_empty() {
            deadline = None;
        } else if deadline.is_none() {
            deadline = Some(Instant::now() + rules.stall);
        }

        tokio::select! {
            () = stopped(shutdown) => {
                return Some((CloseCode::Away, "the gateway stopped"));
            }
            () = expired(deadline) => {
                return Some((CloseCode::Policy, "no acknowledgement in time"));
            }
            // Paused while a message waits. Acknowledgements still arrive below.
            message = messages.next(), if held.is_none() => match message {
                Ok(Some(bytes)) => held = Some(bytes),
                Ok(None) | Err(_) => return closed,
            },
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    let Ok(request) = pb::Request::decode(bytes) else {
                        return Some((CloseCode::Protocol, "malformed request"));
                    };
                    match filter::check(request, rules.session) {
                        Verdict::Forward(request) => {
                            let sent = timeout(rules.stall, requests.send(&request)).await;
                            if !matches!(sent, Ok(Ok(()))) {
                                return closed;
                            }
                        }
                        Verdict::Deny(_) if refusals.len() == MAX_REFUSALS => {
                            return Some((CloseCode::Policy, "too many refused requests"));
                        }
                        Verdict::Deny(reply) => refusals.push_back(reply.encode_to_vec()),
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    let count = acknowledgement(&text);
                    match count.and_then(|count| window.acknowledge(count)) {
                        // Progress restarts the wait for whatever is still held.
                        Some(true) => deadline = None,
                        Some(false) => {}
                        None => return Some((CloseCode::Policy, "invalid acknowledgement")),
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Err(SocketError::Capacity(_))) => {
                    return Some((CloseCode::Size, "message too large"));
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
            },
        }
    }
}

/// False once the socket has failed or has taken nothing for the stall time.
async fn send<S>(socket: &mut WebSocketStream<S>, bytes: Vec<u8>, limit: Duration) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = Message::Binary(bytes.into());
    matches!(timeout(limit, socket.send(message)).await, Ok(Ok(())))
}

/// Returns once the gateway shuts down. The guard of the watched value is
/// not `Send`, so it must not outlive this call.
async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopped| *stopped).await;
}

async fn expired(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tokio_tungstenite::tungstenite::protocol::Role;
    use verlet_daemon::Uuid;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);
    const QUIET: Duration = Duration::from_millis(150);

    type Browser = WebSocketStream<DuplexStream>;

    /// The daemon side of one relayed connection, played by the test.
    struct Daemon(DuplexStream);

    impl Daemon {
        async fn read<M: prost::Message + Default>(&mut self) -> M {
            let mut length = [0; 4];
            let read = self.0.read_exact(&mut length);
            timeout(WAIT, read).await.unwrap().unwrap();
            let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
            self.0.read_exact(&mut bytes).await.unwrap();
            M::decode(bytes.as_slice()).unwrap()
        }

        async fn write(&mut self, bytes: &[u8]) {
            let length = (bytes.len() as u32).to_le_bytes();
            self.0.write_all(&length).await.unwrap();
            self.0.write_all(bytes).await.unwrap();
        }

        /// One reply that carries `text` bytes of text.
        async fn reply(&mut self, id: u64, text: usize) {
            let message = reply(id, "x".repeat(text));
            self.write(&message.encode_to_vec()).await;
        }
    }

    fn reply(id: u64, message: String) -> pb::Message {
        pb::Message {
            body: Some(pb::message::Body::Reply(pb::Reply {
                id,
                body: Some(pb::reply::Body::Error(
                    verlet_recording::wire::pb::Failure {
                        code: String::new(),
                        message,
                    },
                )),
            })),
        }
    }

    fn rules(stall: Duration) -> Arc<Rules> {
        Arc::new(Rules {
            code: Code(*b"0123456789abcdef0123456789abcdef"),
            session: SessionId {
                instance: Uuid::from_u128(7),
                number: 3,
            },
            viewers: Arc::new(Semaphore::new(MAX_VIEWERS)),
            stall,
        })
    }

    struct Gateway {
        rules: Arc<Rules>,
        stop: watch::Sender<bool>,
    }

    impl Gateway {
        fn new(stall: Duration) -> Self {
            Self {
                rules: rules(stall),
                stop: watch::channel(false).0,
            }
        }

        /// An upgraded socket and the daemon connection the gateway opens for it.
        /// The daemon pipe holds `buffer` bytes in each direction.
        async fn socket(&self, buffer: usize) -> (Browser, Daemon) {
            let (near, far) = tokio::io::duplex(64 * 1024);
            let (inner, outer) = tokio::io::duplex(buffer);
            let rules = Arc::clone(&self.rules);
            let shutdown = self.stop.subscribe();
            tokio::spawn(async move {
                let socket =
                    WebSocketStream::from_raw_socket(far, Role::Server, Some(config())).await;
                let connect = move || async move { Ok(relay::over(inner)) };
                run(socket, &rules, connect, shutdown).await;
            });
            let browser = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
            (browser, Daemon(outer))
        }

        /// A socket that has paired and exchanged the handshake.
        async fn paired(&self, buffer: usize) -> (Browser, Daemon) {
            let (mut browser, mut daemon) = self.socket(buffer).await;
            text(&mut browser, self.rules.code.as_str()).await;
            let hello = pb::Hello {
                protocol: PROTOCOL.into(),
                build: "page".into(),
            };
            binary(&mut browser, &hello).await;
            assert_eq!(daemon.read::<pb::Hello>().await, hello);
            let welcome = pb::Welcome {
                protocol: PROTOCOL.into(),
                build: "daemon".into(),
                instance: Uuid::from_u128(7).to_string(),
            };
            daemon.write(&welcome.encode_to_vec()).await;
            assert_eq!(next(&mut browser).await, welcome.encode_to_vec());
            (browser, daemon)
        }
    }

    async fn text(browser: &mut Browser, text: &str) {
        browser.send(Message::text(text)).await.unwrap();
    }

    async fn binary(browser: &mut Browser, message: &impl prost::Message) {
        let bytes = message.encode_to_vec();
        browser.send(Message::Binary(bytes.into())).await.unwrap();
    }

    /// The next binary message.
    async fn next(browser: &mut Browser) -> Vec<u8> {
        match timeout(WAIT, browser.next()).await.unwrap() {
            Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
            other => panic!("expected a binary message, got {other:?}"),
        }
    }

    async fn quiet(browser: &mut Browser) {
        quiet_for(browser, QUIET).await;
    }

    async fn quiet_for(browser: &mut Browser, time: Duration) {
        let next = timeout(time, browser.next()).await;
        assert!(next.is_err(), "expected no message, got {next:?}");
    }

    /// The ID of the next message, which must be a reply.
    async fn reply_id(browser: &mut Browser) -> u64 {
        let message = pb::Message::decode(next(browser).await.as_slice()).unwrap();
        match message.body {
            Some(pb::message::Body::Reply(reply)) => reply.id,
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    /// The close code the gateway sends.
    async fn closed(browser: &mut Browser) -> u16 {
        loop {
            match timeout(WAIT, browser.next()).await.unwrap() {
                Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
                Some(Ok(Message::Binary(_))) => {}
                other => panic!("expected a close frame, got {other:?}"),
            }
        }
    }

    fn request(id: u64, body: pb::request::Body) -> pb::Request {
        pb::Request {
            id,
            body: Some(body),
        }
    }

    fn status(id: u64) -> pb::Request {
        request(
            id,
            pb::request::Body::Status(pb::GetDiagnostics { handle: 1 }),
        )
    }

    fn write(id: u64) -> pb::Request {
        request(id, pb::request::Body::Write(pb::Call::default()))
    }

    #[test]
    fn a_code_is_32_hex_digits_and_matches_only_itself() {
        let code = Code::new().unwrap();
        let text = code.as_str().to_owned();
        assert_eq!(text.len(), 32);
        assert!(text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(text, Code::new().unwrap().as_str());
        assert!(code.matches(text.as_bytes()));
        assert!(!code.matches(&text.as_bytes()[..31]));
        assert!(!code.matches(format!("{text}0").as_bytes()));
        assert!(!code.matches(b""));
        let mut wrong = text.into_bytes();
        wrong[31] ^= 1;
        assert!(!code.matches(&wrong));
        assert_eq!(format!("{code:?}"), "Code(..)");
    }

    #[test]
    fn the_window_counts_messages_and_bytes() {
        let mut window = Window::default();
        for _ in 0..MAX_UNACKED {
            assert!(window.has_room(1));
            window.record(1);
        }
        assert!(!window.has_room(0));
        assert_eq!(window.acknowledge(MAX_UNACKED as u64 + 1), None);
        assert_eq!(window.acknowledge(2), Some(true));
        assert_eq!(window.acknowledge(2), Some(false));
        assert_eq!(window.acknowledge(1), None);
        assert!(window.has_room(1));
        assert_eq!(window.acknowledge(MAX_UNACKED as u64), Some(true));
        assert_eq!((window.bytes, window.sizes.len()), (0, 0));

        // A message of the largest size goes out alone.
        assert!(window.has_room(MAX_OUTSTANDING));
        window.record(MAX_OUTSTANDING);
        assert!(!window.has_room(1));
        window.acknowledge(MAX_UNACKED as u64 + 1).unwrap();
        window.record(MAX_OUTSTANDING - 1);
        assert!(window.has_room(1));
        assert!(!window.has_room(2));
    }

    #[test]
    fn an_acknowledgement_is_a_plain_count() {
        assert_eq!(acknowledgement("ack 0"), Some(0));
        assert_eq!(acknowledgement("ack 18446744073709551615"), Some(u64::MAX));
        for bad in [
            "",
            "ack",
            "ack ",
            "ack  1",
            "ack 1 ",
            "ack +1",
            "ack -1",
            "ack 1.0",
            "ack 18446744073709551616",
            "ACK 1",
            "1",
            "ack 1\n",
        ] {
            assert_eq!(acknowledgement(bad), None, "{bad:?}");
        }
    }

    #[tokio::test]
    async fn a_socket_pairs_before_the_daemon_is_reached() {
        let gateway = Gateway::new(STALL);
        for attempt in [
            Some(Message::text("0123456789abcdef0123456789abcdee")),
            Some(Message::text("0123456789ABCDEF0123456789ABCDEF")),
            Some(Message::text("")),
            Some(Message::Binary(
                b"0123456789abcdef0123456789abcdef"[..].into(),
            )),
            // Nothing at all: the gateway gives up after two seconds.
            None,
        ] {
            let (mut browser, mut daemon) = gateway.socket(1024).await;
            if let Some(message) = attempt.clone() {
                browser.send(message).await.unwrap();
            }
            assert_eq!(closed(&mut browser).await, UNPAIRED, "{attempt:?}");
            // The gateway never opened its side of the daemon pipe.
            let mut byte = [0];
            assert_eq!(daemon.0.read(&mut byte).await.unwrap(), 0);
        }
        assert_eq!(gateway.rules.viewers.available_permits(), MAX_VIEWERS);
    }

    #[tokio::test]
    async fn a_fifth_viewer_is_turned_away_until_one_leaves() {
        let gateway = Gateway::new(STALL);
        let mut viewers = Vec::new();
        for _ in 0..MAX_VIEWERS {
            viewers.push(gateway.paired(1024).await);
        }
        let (mut browser, _daemon) = gateway.socket(1024).await;
        text(&mut browser, gateway.rules.code.as_str()).await;
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Again));

        let (mut leaving, _) = viewers.pop().unwrap();
        leaving.close(None).await.unwrap();
        while leaving.next().await.is_some_and(|message| message.is_ok()) {}
        // The slot returns once the gateway has finished the closing handshake.
        let deadline = Instant::now() + WAIT;
        while gateway.rules.viewers.available_permits() == 0 {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        gateway.paired(1024).await;
    }

    #[tokio::test]
    async fn the_handshake_stops_on_another_protocol() {
        let gateway = Gateway::new(STALL);

        // A page from another version still learns which daemon it reached.
        let (mut browser, mut daemon) = gateway.socket(1024).await;
        text(&mut browser, gateway.rules.code.as_str()).await;
        let hello = pb::Hello {
            protocol: "verlet.session.v0".into(),
            build: "old".into(),
        };
        binary(&mut browser, &hello).await;
        assert_eq!(daemon.read::<pb::Hello>().await, hello);
        let welcome = pb::Welcome {
            protocol: PROTOCOL.into(),
            ..Default::default()
        };
        daemon.write(&welcome.encode_to_vec()).await;
        assert_eq!(next(&mut browser).await, welcome.encode_to_vec());
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Protocol));

        // Text, an oversized hello and bytes that are no message end the socket.
        let long = pb::Hello {
            protocol: PROTOCOL.into(),
            build: "b".repeat(relay::MAX_HELLO),
        };
        for first in [
            Message::text("ack 0"),
            Message::Binary(long.encode_to_vec().into()),
            Message::Binary(vec![0xff; 8].into()),
        ] {
            let (mut browser, _daemon) = gateway.socket(1024).await;
            text(&mut browser, gateway.rules.code.as_str()).await;
            browser.send(first).await.unwrap();
            assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Protocol));
        }

        // No daemon behind the gateway.
        let (near, far) = tokio::io::duplex(1024);
        let rules = Arc::clone(&gateway.rules);
        let shutdown = gateway.stop.subscribe();
        tokio::spawn(async move {
            let socket = WebSocketStream::from_raw_socket(far, Role::Server, Some(config())).await;
            let connect = || async { Err(io::ErrorKind::NotFound.into()) };
            run(socket, &rules, connect, shutdown).await;
        });
        let mut browser = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        text(&mut browser, gateway.rules.code.as_str()).await;
        binary(&mut browser, &hello).await;
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Error));
    }

    #[tokio::test]
    async fn reads_reach_the_daemon_and_everything_else_is_answered_here() {
        let gateway = Gateway::new(STALL);
        let (mut browser, mut daemon) = gateway.paired(1024).await;

        // An empty open gains the served session.
        let open = pb::request::Body::Open(pb::Open::default());
        binary(&mut browser, &request(1, open)).await;
        let forwarded: pb::Request = daemon.read().await;
        let pinned = pb::SessionRef {
            instance: Uuid::from_u128(7).to_string(),
            number: 3,
        };
        let expected = pb::request::Body::Open(pb::Open {
            session: Some(pinned.clone()),
            token: Vec::new(),
        });
        assert_eq!(forwarded, request(1, expected));

        // A write, another session and a token never reach the daemon.
        let other = pb::SessionRef {
            number: 4,
            ..pinned.clone()
        };
        for (id, body) in [
            (2, pb::request::Body::Write(pb::Call::default())),
            (
                3,
                pb::request::Body::Open(pb::Open {
                    session: Some(other),
                    token: Vec::new(),
                }),
            ),
            (
                4,
                pb::request::Body::Open(pb::Open {
                    session: Some(pinned),
                    token: vec![0; 16],
                }),
            ),
            (5, pb::request::Body::Sessions(pb::Sessions {})),
        ] {
            binary(&mut browser, &request(id, body)).await;
            let refusal = pb::Message::decode(next(&mut browser).await.as_slice()).unwrap();
            let Some(pb::message::Body::Reply(reply)) = refusal.body else {
                panic!("expected a reply");
            };
            assert_eq!(reply.id, id);
            let Some(pb::reply::Body::Error(failure)) = reply.body else {
                panic!("expected a failure");
            };
            assert_eq!(failure.code, "permission_denied");
        }
        binary(&mut browser, &status(6)).await;
        assert_eq!(daemon.read::<pb::Request>().await, status(6));

        // Daemon bytes pass through as they are.
        daemon.write(b"any bytes").await;
        assert_eq!(next(&mut browser).await, b"any bytes");

        // Bytes that are no request end the socket.
        let garbage = Message::Binary(vec![0xff; 8].into());
        browser.send(garbage).await.unwrap();
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Protocol));
    }

    #[tokio::test]
    async fn an_oversized_request_closes_the_socket() {
        let gateway = Gateway::new(STALL);
        let (mut browser, _daemon) = gateway.paired(1024).await;
        let large = Message::Binary(vec![0; relay::MAX_REQUEST + 1].into());
        // The gateway stops reading, so the send itself may fail.
        let _ = timeout(WAIT, browser.send(large)).await.unwrap();
        loop {
            match timeout(WAIT, browser.next()).await.unwrap() {
                Some(Ok(Message::Close(Some(frame)))) => {
                    assert_eq!(frame.code, CloseCode::Size);
                    break;
                }
                Some(Ok(_)) => {}
                // The pipe closed before the close frame could be read.
                Some(Err(_)) | None => break,
            }
        }
    }

    #[tokio::test]
    async fn an_unacknowledged_window_pauses_the_daemon_and_resumes() {
        let gateway = Gateway::new(STALL);
        // A pipe too small to hide messages the gateway has not taken.
        let (mut browser, mut daemon) = gateway.paired(64).await;

        // The welcome is the first unacknowledged message.
        let total = 2 * MAX_UNACKED as u64;
        let feed = tokio::spawn(async move {
            for id in 0..total {
                daemon.reply(id, 200).await;
            }
            daemon
        });
        for id in 0..MAX_UNACKED as u64 - 1 {
            assert_eq!(reply_id(&mut browser).await, id);
        }
        quiet(&mut browser).await;
        assert!(!feed.is_finished(), "the gateway kept reading the daemon");

        // A refusal waits for room as well, and an unchanged count frees none.
        binary(&mut browser, &write(900)).await;
        text(&mut browser, "ack 0").await;
        quiet(&mut browser).await;

        // One acknowledged message makes room for one more: the refusal.
        text(&mut browser, "ack 1").await;
        assert_eq!(reply_id(&mut browser).await, 900);
        quiet(&mut browser).await;

        // Acknowledging as it reads, the browser receives the rest in order.
        let mut read = MAX_UNACKED as u64 + 1;
        let mut replies = MAX_UNACKED as u64 - 1;
        while replies < total {
            text(&mut browser, &format!("ack {read}")).await;
            assert_eq!(reply_id(&mut browser).await, replies);
            read += 1;
            replies += 1;
        }
        let mut daemon = timeout(WAIT, feed).await.unwrap().unwrap();

        // Requests still pass both ways afterwards.
        text(&mut browser, &format!("ack {read}")).await;
        binary(&mut browser, &status(7)).await;
        assert_eq!(daemon.read::<pb::Request>().await, status(7));
    }

    #[tokio::test]
    async fn outstanding_bytes_close_the_window_before_the_count_does() {
        let gateway = Gateway::new(STALL);
        let (mut browser, mut daemon) = gateway.paired(64 * 1024).await;
        text(&mut browser, "ack 1").await;

        // Two of these fit in the byte limit and a third does not.
        let text_bytes = MAX_OUTSTANDING / 2 - 64;
        let feed = tokio::spawn(async move {
            for id in 0..3 {
                daemon.reply(id, text_bytes).await;
            }
            daemon
        });
        assert_eq!(reply_id(&mut browser).await, 0);
        assert_eq!(reply_id(&mut browser).await, 1);
        quiet(&mut browser).await;
        text(&mut browser, "ack 2").await;
        assert_eq!(reply_id(&mut browser).await, 2);
        timeout(WAIT, feed).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_count_that_decreases_or_runs_ahead_closes_the_socket() {
        let gateway = Gateway::new(STALL);
        for acknowledgements in [
            &["ack 2"][..],
            &["ack 1", "ack 0"],
            &["ack one"],
            &["0123456789abcdef0123456789abcdef"],
        ] {
            let (mut browser, _daemon) = gateway.paired(1024).await;
            for acknowledgement in acknowledgements {
                text(&mut browser, acknowledgement).await;
            }
            let code = closed(&mut browser).await;
            assert_eq!(code, u16::from(CloseCode::Policy), "{acknowledgements:?}");
        }
    }

    #[tokio::test]
    async fn a_page_that_ignores_refusals_is_closed() {
        let gateway = Gateway::new(STALL);
        let (mut browser, mut daemon) = gateway.paired(64).await;
        let feed = tokio::spawn(async move {
            for id in 0..MAX_UNACKED as u64 {
                daemon.reply(id, 100).await;
            }
            daemon
        });
        // With the window full, each refusal has to wait.
        for _ in 1..MAX_UNACKED {
            next(&mut browser).await;
        }
        for id in 0..=MAX_REFUSALS as u64 {
            binary(&mut browser, &write(id)).await;
        }
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Policy));
        feed.abort();
    }

    #[tokio::test]
    async fn a_stalled_socket_is_closed_and_its_slot_returns() {
        let stall = Duration::from_secs(1);
        let gateway = Gateway::new(stall);
        let (mut browser, mut daemon) = gateway.paired(64).await;
        let (mut idle, _idle_daemon) = gateway.paired(64).await;
        let feed = tokio::spawn(async move {
            for id in 0..MAX_UNACKED as u64 + 2 {
                daemon.reply(id, 100).await;
            }
            daemon
        });
        for _ in 1..MAX_UNACKED {
            next(&mut browser).await;
        }
        let started = Instant::now();
        // Progress restarts the wait: the first deadline passes in silence.
        tokio::time::sleep(stall / 2).await;
        text(&mut browser, "ack 1").await;
        next(&mut browser).await;
        quiet_for(&mut browser, stall * 3 / 4).await;
        // A repeated count is not progress.
        text(&mut browser, "ack 1").await;
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Policy));
        let elapsed = started.elapsed();
        assert!(elapsed >= stall * 3 / 2 - QUIET, "{elapsed:?}");
        assert!(elapsed < stall * 4, "{elapsed:?}");

        // An unacknowledged message with nothing waiting behind it is not a stall.
        quiet(&mut idle).await;
        let deadline = Instant::now() + WAIT;
        while gateway.rules.viewers.available_permits() != MAX_VIEWERS - 1 {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        feed.abort();
    }

    #[tokio::test]
    async fn the_socket_ends_with_the_daemon_and_with_the_gateway() {
        let gateway = Gateway::new(STALL);
        let (mut browser, daemon) = gateway.paired(1024).await;
        drop(daemon);
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Away));

        let (mut browser, mut daemon) = gateway.paired(1024).await;
        gateway.stop.send_replace(true);
        assert_eq!(closed(&mut browser).await, u16::from(CloseCode::Away));
        // The daemon connection closes with the socket.
        let mut byte = [0];
        assert_eq!(
            timeout(WAIT, daemon.0.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
}
