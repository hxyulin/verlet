//! Real `verlet host --stdio` processes, driven as an editor extension does.
//!
//! Every test uses its own service endpoint and mock targets. No test opens
//! hardware.

#![cfg(feature = "mock")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use verlet_client::{Access, Attach, Client, Link, SessionId, Watch};
use verlet_core::probe::board::{Action, Confirmed};
use verlet_core::{Receive, WatchEvent, WatchOptions};
use verlet_daemon::Endpoint;

const WAIT: Duration = Duration::from_secs(10);
const OPEN: u8 = 0;
const MESSAGE: u8 = 1;
const ACK: u8 = 2;
const CLOSE: u8 = 3;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn endpoint() -> String {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("host-{}-{n}", std::process::id())
}

fn verlet(endpoint: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_verlet"));
    command
        .env("VERLET_DAEMON_ENDPOINT", endpoint)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Starts one process at a time. On macOS a process that starts while another
/// thread creates a pipe can inherit it. A helper then never sees its stdin
/// close.
fn spawn(command: &mut Command) -> Child {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    command.spawn().unwrap()
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn frame(view: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = (payload.len() as u32 + 5).to_le_bytes().to_vec();
    bytes.extend(view.to_le_bytes());
    bytes.push(kind);
    bytes.extend(payload);
    bytes
}

#[derive(Clone)]
struct Pipe(Arc<Mutex<Option<ChildStdin>>>);

impl Pipe {
    /// A helper that has exited takes no more frames.
    fn send(&self, view: u32, kind: u8, payload: &[u8]) {
        if let Some(stdin) = &mut *self.0.lock().unwrap() {
            let _ = stdin.write_all(&frame(view, kind, payload));
        }
    }
}

type Routes = Arc<Mutex<HashMap<u32, mpsc::Sender<(u8, Vec<u8>)>>>>;

struct Host {
    child: Child,
    pipe: Pipe,
    routes: Routes,
}

impl Host {
    fn new(endpoint: &str) -> Self {
        let mut child = spawn(verlet(endpoint, &["host", "--stdio"]).stderr(Stdio::inherit()));
        let mut stdout = child.stdout.take().unwrap();
        let routes = Routes::default();
        let read = Arc::clone(&routes);
        thread::spawn(move || {
            let mut header = [0; 9];
            while stdout.read_exact(&mut header).is_ok() {
                let number = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
                let mut payload = vec![0; number(0) as usize - 5];
                stdout.read_exact(&mut payload).unwrap();
                if let Some(route) = read.lock().unwrap().get(&number(4)) {
                    let _ = route.send((header[8], payload));
                }
            }
            read.lock().unwrap().clear();
        });
        Self {
            pipe: Pipe(Arc::new(Mutex::new(child.stdin.take()))),
            child,
            routes,
        }
    }

    /// Connect one view, as its webview does through the extension.
    fn view(&self, number: u32) -> View {
        let (route, frames) = mpsc::channel();
        self.routes.lock().unwrap().insert(number, route);
        self.pipe.send(number, OPEN, &[]);
        self.pipe
            .send(number, MESSAGE, &verlet_client::hello("test"));
        let (kind, welcome) = frames.recv_timeout(WAIT).unwrap();
        assert_eq!(kind, MESSAGE, "{}", String::from_utf8_lossy(&welcome));
        self.pipe.send(number, ACK, &1u64.to_le_bytes());
        let (client, link) = verlet_client::connect(&welcome).unwrap();
        let Link {
            incoming,
            mut outgoing,
        } = link;

        let state = Arc::new(State::default());
        state.received.store(1, Ordering::SeqCst);
        let pipe = self.pipe.clone();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            while let Some(request) = runtime.block_on(outgoing.next()) {
                pipe.send(number, MESSAGE, &request);
            }
            pipe.send(number, CLOSE, &[]);
        });
        let (pipe, seen) = (self.pipe.clone(), Arc::clone(&state));
        thread::spawn(move || {
            for (kind, payload) in frames {
                if kind == CLOSE {
                    *seen.closed.lock().unwrap() = Some(String::from_utf8(payload).unwrap());
                    return;
                }
                incoming.receive(&payload).unwrap();
                let count = seen.received.fetch_add(1, Ordering::SeqCst) + 1;
                if !seen.paused.load(Ordering::SeqCst) {
                    pipe.send(number, ACK, &count.to_le_bytes());
                }
            }
        });
        View {
            client,
            number,
            state,
        }
    }

    /// Close stdin, as the extension does when its window closes.
    fn finish(mut self) {
        self.pipe.0.lock().unwrap().take();
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            assert!(Instant::now() < deadline, "the helper did not exit");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct State {
    received: AtomicU64,
    paused: AtomicBool,
    closed: Mutex<Option<String>>,
}

struct View {
    client: Client,
    number: u32,
    state: Arc<State>,
}

impl View {
    fn attach(&self) -> SessionId {
        let attached = self.client.attach(Attach::Demo, Access::Private, false);
        attached.unwrap().id
    }

    fn watch(&self, id: SessionId) -> Watch {
        let session = self.client.open(id).unwrap();
        let speed = "sim.speed".parse().unwrap();
        session
            .watch_with(&speed, &[], WatchOptions::new(1000))
            .unwrap()
    }

    fn listed(&self) -> Vec<SessionId> {
        let sessions = self.client.sessions().unwrap();
        sessions.into_iter().map(|s| s.id).collect()
    }
}

fn samples(watch: &mut Watch, count: usize) {
    for _ in 0..count {
        match watch.recv_timeout(WAIT).unwrap() {
            Receive::Event(WatchEvent::Sample(_) | WatchEvent::Gap { .. }) => {}
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

#[test]
fn a_private_session_outlives_its_view_and_ends_with_the_helper() {
    let endpoint = endpoint();
    let host = Host::new(&endpoint);
    let first = host.view(1);
    let id = first.attach();
    samples(&mut first.watch(id), 20);
    drop(first);

    // Another view of this window finds the session and needs no token.
    let second = host.view(2);
    assert_eq!(second.listed(), [id]);
    samples(&mut second.watch(id), 20);

    // Another process does not see it.
    let other = verlet_daemon::connect(&Endpoint::named(&*endpoint))
        .unwrap()
        .unwrap();
    assert!(other.sessions().unwrap().is_empty());
    assert_eq!(other.open(id).unwrap_err().code(), "unknown_session");

    // A user session is visible outside, which shows when both have ended.
    let shared = second
        .client
        .attach(Attach::Demo, Access::User, false)
        .unwrap()
        .id;
    assert_eq!(other.sessions().unwrap().len(), 1);
    // The view that did not attach the private session can detach it.
    second.client.detach(id).unwrap();
    assert_eq!(second.listed(), [shared]);
    assert_eq!(
        second.client.open(id).unwrap_err().code(),
        "unknown_session"
    );
    host.finish();
    eventually("the session ends with the helper", || {
        other.sessions().unwrap().is_empty()
    });
}

#[test]
fn only_the_views_of_a_window_can_reset_its_board() {
    let endpoint = endpoint();
    let host = Host::new(&endpoint);
    let profile = include_str!("../../../docs/examples/mock/h723.toml");
    let attach = Attach::MockProfile(profile.into());
    let first = host.view(1).client;
    let id = first.attach(attach, Access::User, false).unwrap().id;

    let reset = |client: &Client| {
        let board = client.open(id).unwrap().board().unwrap().unwrap();
        board.control(Action::Reset, Confirmed::by_user())
    };
    reset(&first).unwrap();
    reset(&host.view(2).client).unwrap();
    let other = verlet_daemon::connect(&Endpoint::named(&*endpoint))
        .unwrap()
        .unwrap();
    assert_eq!(reset(&other).unwrap_err().code(), "permission_denied");
    host.finish();
}

#[test]
fn a_view_that_stops_reading_delays_no_other() {
    let host = Host::new(&endpoint());
    let (slow, quick) = (host.view(1), host.view(2));
    let id = slow.attach();
    let mut stalled = slow.watch(id);
    samples(&mut stalled, 1);
    slow.state.paused.store(true, Ordering::SeqCst);
    let mut live = quick.watch(id);

    // The helper sends 32 messages past the last count, then none.
    let received = || slow.state.received.load(Ordering::SeqCst);
    let paused = received();
    eventually("the view's window is full", || {
        let before = received();
        samples(&mut live, 200);
        received() == before && before >= paused
    });
    let full = received();
    assert!(full <= paused + 33, "{paused} to {full}");
    samples(&mut live, 500);
    assert_eq!(quick.listed(), [id]);
    assert_eq!(received(), full);

    // It continues where it stopped.
    slow.state.paused.store(false, Ordering::SeqCst);
    host.pipe.send(slow.number, ACK, &received().to_le_bytes());
    eventually("the view receives again", || received() > full + 40);
    assert_eq!(slow.listed(), [id]);
}

#[test]
fn a_lost_service_ends_the_views_and_the_next_one_starts_another() {
    let endpoint = endpoint();
    let mut service = spawn(&mut verlet(&endpoint, &["daemon"]));
    eventually("the service listens", || {
        matches!(
            verlet_daemon::connect(&Endpoint::named(&*endpoint)),
            Ok(Some(_))
        )
    });
    let host = Host::new(&endpoint);
    let view = host.view(1);
    let id = view.attach();
    service.kill().unwrap();
    service.wait().unwrap();
    let closed = || view.state.closed.lock().unwrap().clone();
    eventually("the view ends", || closed().is_some());
    assert!(closed().unwrap().contains(r#""code":"disconnected""#));

    let next = host.view(2);
    assert_ne!(next.client.instance(), view.client.instance());
    assert!(next.listed().is_empty());
    assert!(next.client.open(id).is_err());
    let id = next.attach();
    samples(&mut next.watch(id), 5);
    host.finish();
}

#[test]
fn a_broken_frame_ends_the_helper_with_an_error() {
    let cases = [
        frame(1, 9, &[]),
        frame(1, ACK, &[1]),
        [frame(1, OPEN, &[]), frame(1, OPEN, &[])].concat(),
        4u32.to_le_bytes().to_vec(),
        u32::MAX.to_le_bytes().to_vec(),
        vec![5, 0, 0],
    ];
    for bytes in cases {
        let mut child = spawn(&mut verlet(&endpoint(), &["host", "--stdio"]));
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{bytes:?}");
        assert!(!output.stderr.is_empty(), "{bytes:?}");
    }
    // Frames for a view that has ended are not an error.
    let mut child = spawn(&mut verlet(&endpoint(), &["host", "--stdio"]));
    let late = [frame(7, MESSAGE, b"late"), frame(7, CLOSE, &[])].concat();
    child.stdin.take().unwrap().write_all(&late).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
}
