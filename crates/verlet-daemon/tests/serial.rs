//! A daemon owns a serial port and shares the firmware link behind it.
//! The port is a pseudo terminal with a firmware runtime on its far end.
//! No test opens hardware.
#![cfg(unix)]

use std::thread;
use std::time::{Duration, Instant};

use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc;
use verlet_core::{
    Acquisition, CapabilityId, ClockSource, Device, Interface, Operation, Receive, Source,
    Transport, Value, WatchEvent, WatchOptions,
};
use verlet_daemon::pb;
use verlet_daemon::{
    Access, Attach, BUILD, Client, Limits, PROTOCOL, RecordingState, Server, Session, Watch,
};

#[path = "../../verlet-core/tests/support/board.rs"]
mod board;
use board::{BOOT_ID, Board, TICK_US};

const WAIT: Duration = Duration::from_secs(5);
const BAUD: u32 = 921_600;

/// A server on its own thread, reached through in-memory pipes.
struct Host {
    server: Server,
    streams: Option<mpsc::UnboundedSender<DuplexStream>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Host {
    fn new() -> Self {
        let server = Server::new(Limits::default());
        let (streams, mut incoming) = mpsc::unbounded_channel::<DuplexStream>();
        let accepting = server.clone();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                while let Some(stream) = incoming.recv().await {
                    accepting.accept(stream);
                }
            });
            accepting.shutdown();
        });
        Self {
            server,
            streams: Some(streams),
            thread: Some(thread),
        }
    }

    fn pipe(&self) -> DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.streams.as_ref().unwrap().send(far).unwrap();
        near
    }

    fn client(&self) -> Client {
        verlet_daemon::connect_over(self.pipe()).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        drop(self.streams.take());
        self.thread.take().unwrap().join().unwrap();
    }
}

fn id(text: &str) -> CapabilityId {
    text.parse().unwrap()
}

fn serial(path: &str, baud: u32) -> Attach {
    Attach::Serial {
        target: "bench".parse().unwrap(),
        path: path.into(),
        baud,
    }
}

fn code<T>(result: Result<T, verlet_daemon::Error>) -> String {
    match result {
        Ok(_) => panic!("expected a failure"),
        Err(error) => error.code().to_owned(),
    }
}

fn watch(session: &Session) -> Watch {
    session
        .watch_with(&id("loop.ticks"), &[], WatchOptions::new(100))
        .unwrap()
}

/// Time and counter of the next sample.
fn sample(watch: &mut Watch) -> (u64, u32) {
    match watch.recv_timeout(WAIT).unwrap() {
        Receive::Event(WatchEvent::Sample(sample)) => match sample.value {
            Value::U32(ticks) => (sample.time_us, ticks),
            other => panic!("expected a counter, got {other:?}"),
        },
        other => panic!("expected a sample, got {other:?}"),
    }
}

/// Drains a watch to its terminal error.
fn end(watch: &mut Watch) -> verlet_daemon::Error {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < WAIT, "the watch never ended");
        match watch.recv_timeout(WAIT) {
            Ok(Receive::Event(_) | Receive::TimedOut) => {}
            Ok(Receive::Closed) => panic!("a lost session ends a watch with an error"),
            Err(error) => return error,
        }
    }
}

/// Polls until `done`, for work that finishes on a daemon thread.
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timed out waiting until {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn recording_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("verlet-{}.mcap", verlet_daemon::Uuid::new_v4()))
}

fn record_ticks() -> [verlet_recording::Request; 1] {
    [verlet_recording::Request {
        id: id("loop.ticks"),
        selection: Vec::new(),
        options: WatchOptions::new(100),
        origin_json: None,
    }]
}

// Use the H723 driver's scalar IDs with deliberately different cable grants.
verlet_firmware::capabilities! {
    "telemetry.rx.overruns": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static OVERRUNS [read, subscribe], }
    "telemetry.rx.framing": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static FRAMING [read, subscribe], }
    "telemetry.rx.noise": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static NOISE [read, subscribe], }
}

verlet_firmware::expose! {
    static DIAGNOSTICS;
    "telemetry.rx.overruns": [read, subscribe];
    "telemetry.rx.framing": [read];
}

#[test]
fn shared_driver_counter_preserves_exposure_and_wrap_in_replay() {
    let board = Board::with_catalog(&DIAGNOSTICS);
    OVERRUNS.publish(u32::MAX);
    FRAMING.publish(3);
    NOISE.publish(7);
    let host = Host::new();
    let owner = host.client();
    let attached = owner
        .attach(serial(&board.path, BAUD), Access::User, false)
        .unwrap();
    let a = owner.open(attached.id).unwrap();
    let b = host.client().open(attached.id).unwrap();
    let overrun = id("telemetry.rx.overruns");
    let framing = id("telemetry.rx.framing");
    let options = WatchOptions::new(100);
    assert_eq!(b.read(&framing).unwrap().reading().value, Value::U32(3));
    assert_eq!(
        code(b.watch_with(&framing, &[], options.clone())),
        "unsupported_operation"
    );
    assert_eq!(
        code(b.read(&id("telemetry.rx.noise"))),
        "unknown_capability"
    );

    let mut first = a.watch_with(&overrun, &[], options.clone()).unwrap();
    let mut second = b.watch_with(&overrun, &[], options.clone()).unwrap();
    let file = recording_path();
    let request = verlet_recording::Request {
        id: overrun.clone(),
        selection: Vec::new(),
        options,
        origin_json: None,
    };
    let job = a.start_recording(&file, [request], None).unwrap();
    eventually("the recorder saw the initial count", || {
        a.recording(job.id).unwrap().stats.samples > 0
    });
    OVERRUNS.publish(0);
    let first_zero = |watch: &mut Watch| {
        let start = Instant::now();
        let mut prior = 0;
        loop {
            let (time, count) = sample(watch);
            if count == 0 {
                assert!(prior > 0);
                return (time, prior);
            }
            assert_eq!(count, u32::MAX);
            prior += 1;
            assert!(start.elapsed() < WAIT, "counter never wrapped");
        }
    };
    let (wrapped_at, prior) = first_zero(&mut first);
    assert_eq!(first_zero(&mut second).0, wrapped_at);
    // The recorder joined after the first watch, so it cannot have more
    // pre-wrap samples than that watch, even if its writer fell behind.
    eventually("the recorder followed the wrap", || {
        a.recording(job.id).unwrap().stats.samples > prior
    });
    assert_eq!(
        a.stop_recording(job.id).unwrap().state,
        RecordingState::Complete
    );
    owner.detach(attached.id).unwrap();

    let replay = verlet_recording::Recording::open(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(replay.streams()[0].id, overrun);
    assert_eq!(replay.streams()[0].clock, ClockSource::Target);
    let events = replay.seek(0);
    assert!(
        matches!(&events[0].observation, WatchEvent::Sample(s) if s.value == Value::U32(u32::MAX))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.observation, WatchEvent::Sample(s)
        if s.time_us == wrapped_at && s.value == Value::U32(0)))
    );
}

#[test]
fn a_trace_has_one_reader_per_attachment_and_releases_on_disconnect() {
    let board = Board::start();
    let host = Host::new();
    let admin = host.client();
    let attached = admin
        .attach(serial(&board.path, BAUD), Access::User, false)
        .unwrap();
    let guest = host.client();
    let first = admin.open(attached.id).unwrap();
    let second = guest.open(attached.id).unwrap();
    let mut ticks = watch(&first);
    let mut trace = first.trace().unwrap();
    // Without the firmware trace feature this board rejects the opcode.
    // With it enabled the board recognizes the opcode but has no profiler.
    assert_eq!(code(trace.read()), "trace_unsupported");
    assert_eq!(code(first.trace()), "busy");
    assert_eq!(code(second.trace()), "busy");
    let _ = sample(&mut ticks);
    drop(trace);
    // A release and reacquire on the same connection are ordered.
    drop(first.trace().unwrap());
    let mut held = None;
    eventually("the second client can start tracing", || {
        held = second.trace().ok();
        held.is_some()
    });
    guest.disconnect();
    eventually("disconnect releases the trace", || first.trace().is_ok());
    assert!(held.unwrap().read().is_err());
    let _ = sample(&mut ticks);
}

#[test]
fn the_session_map_tracks_the_trace_slot_without_taking_it() {
    use verlet_core::ActionReason::*;
    use verlet_core::SessionAction;

    let board = Board::start();
    let host = Host::new();
    let admin = host.client();
    let attached = admin
        .attach(serial(&board.path, BAUD), Access::User, false)
        .unwrap();
    let guest = host.client();
    let first = admin.open(attached.id).unwrap();
    let second = guest.open(attached.id).unwrap();
    let trace = |session: &Session| {
        let map = session.capability_map().unwrap();
        assert!(map.capabilities.eq(session.discovery()));
        match map.actions.as_slice() {
            [
                SessionAction::StartTaskTrace(trace),
                SessionAction::InspectLink,
            ] => *trace,
            other => panic!("{other:?}"),
        }
    };

    // A free slot with no reply yet. Looking never reserves it.
    for _ in 0..3 {
        for session in [&first, &second] {
            assert_eq!(trace(session).reason(), Some(ProfilerUnchecked));
        }
    }
    let mut reader = first.trace().unwrap();
    // Reserving the slot asks the board nothing, so support stays open.
    for session in [&first, &second] {
        let held = trace(session);
        assert_eq!((held.supported(), held.busy()), (None, true));
        assert_eq!(held.reason(), Some(TraceBusy));
    }
    assert_eq!(code(second.trace()), "busy");

    // This board refuses the trace. The slot hides that until its release.
    assert_eq!(code(reader.read()), "trace_unsupported");
    let held = trace(&second);
    assert_eq!((held.supported(), held.busy()), (Some(false), true));
    assert_eq!(held.reason(), Some(TraceBusy));
    drop(reader);
    // A release and the next request on the same connection are ordered.
    assert_eq!(trace(&first).reason(), Some(TraceUnsupported));
    eventually("the other client sees the release", || {
        trace(&second).reason() == Some(TraceUnsupported)
    });
    // An unsupported profiler does not occupy the slot.
    drop(second.trace().unwrap());

    // After the port is gone there is no map to act on.
    admin.detach(attached.id).unwrap();
    assert_eq!(
        first.capability_map().map(|_| ()).unwrap_err().code(),
        "disconnected"
    );
}

#[test]
fn two_clients_share_one_serial_port_and_a_daemon_recording() {
    let board = Board::start();
    let host = Host::new();
    let admin = host.client();
    let attached = admin
        .attach(serial(&board.path, BAUD), Access::User, false)
        .unwrap();

    // The IDs and the route are the ones this attachment has.
    assert_eq!(attached.id.instance, host.server.instance());
    assert_eq!(attached.target.id.as_str(), "bench");
    let connection = attached.target.connection;
    assert_eq!(connection.device, Device::Serial);
    assert_eq!(connection.interface, Interface::Runtime);
    assert_eq!(connection.transport, Transport::Usart);
    let listed = admin.sessions().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id, &listed[0].target),
        (attached.id, &attached.target)
    );

    // Another process joins by ID. The catalog came from the board.
    let guest = host.client();
    let first = admin.open(attached.id).unwrap();
    let second = guest.open(attached.id).unwrap();
    assert_eq!(second.target(), &attached.target);
    let names: Vec<_> = second.discovery().map(|(c, _)| c.id.as_str()).collect();
    assert_eq!(names, ["motor.speed", "loop.ticks"]);
    for (_, bindings) in second.discovery() {
        for binding in bindings {
            assert_eq!(binding.source, Source::Runtime);
            assert_eq!(binding.id.as_str(), "runtime");
        }
    }

    // A read carries the target time of its reply.
    let observation = second.read(&id("loop.ticks")).unwrap();
    let reading = observation.reading();
    assert_eq!(
        (reading.source, reading.clock),
        (Source::Runtime, ClockSource::Target)
    );
    let Value::U32(ticks) = reading.value else {
        panic!("expected a counter")
    };
    assert!(reading.time_us.abs_diff(u64::from(ticks) * TICK_US) <= 2 * TICK_US);

    // Both clients watch one device stream on the target clock.
    let mut one = watch(&first);
    let mut two = watch(&second);
    for watch in [&mut one, &mut two] {
        assert_eq!(watch.source(), Source::Runtime);
        assert_eq!(watch.clock_source(), ClockSource::Target);
        assert_eq!(watch.acquisition(), Acquisition::Stream);
        assert_eq!(watch.binding().operation, Operation::Subscribe);
        for _ in 0..10 {
            let (time_us, ticks) = sample(watch);
            assert_eq!(time_us, u64::from(ticks) * TICK_US);
        }
    }

    // The status names the board and holds no probe.
    eventually("the daemon has renewed the lease", || {
        let link = second.status().unwrap().link.unwrap();
        link.diagnostics.device_time_us.is_some()
    });
    let status = second.status().unwrap();
    assert!(status.probe.is_none() && status.firmware.is_none());
    let link = status.link.unwrap();
    assert_eq!(link.info.boot_id, BOOT_ID);
    assert_eq!(
        (link.info.entries, u64::from(link.info.tick_us)),
        (2, TICK_US)
    );
    assert_eq!(code(second.probe_diagnostics()), "invalid_request");

    // One owner per port. A second attachment opens nothing.
    assert_eq!(
        code(guest.attach(serial(&board.path, BAUD), Access::User, false)),
        "port_busy"
    );
    assert_eq!(guest.sessions().unwrap().len(), 1);

    // The daemon records the stream with its route and clock.
    let file = recording_path();
    let job = second.start_recording(&file, record_ticks(), None).unwrap();
    assert_eq!(job.state, RecordingState::Running);
    eventually("the job has samples", || {
        second.recording(job.id).unwrap().stats.samples >= 20
    });
    let done = second.stop_recording(job.id).unwrap();
    assert_eq!(done.state, RecordingState::Complete);
    assert_eq!(done.stats.missing, 0);
    let recording = verlet_recording::Recording::open(&file).unwrap();
    let stream = &recording.streams()[0];
    assert_eq!(stream.target.as_str(), "bench");
    assert_eq!(stream.binding.as_str(), "runtime");
    assert_eq!(
        (stream.source, stream.acquisition, stream.clock),
        (Source::Runtime, Acquisition::Stream, ClockSource::Target)
    );
    assert!(stream.failure.is_none());
    std::fs::remove_file(&file).unwrap();

    // Losing the administrator detaches the session for everyone, ends a
    // running job and frees the port.
    let file = recording_path();
    let job = second.start_recording(&file, record_ticks(), None).unwrap();
    drop(one);
    drop(first);
    drop(admin);
    assert_eq!(end(&mut two).code(), "disconnected");
    eventually("the daemon forgets the session", || {
        guest.sessions().unwrap().is_empty()
    });
    assert_eq!(code(second.read(&id("loop.ticks"))), "disconnected");
    assert_eq!(code(guest.open(attached.id)), "unknown_session");
    eventually("the job has ended", || {
        // The job goes with its session. Its file stays playable.
        second
            .recording(job.id)
            .map_or(true, |job| job.state != RecordingState::Running)
    });
    eventually("the writer has closed the file", || {
        verlet_recording::Recording::open(&file).is_ok()
    });
    std::fs::remove_file(&file).unwrap();
    eventually("the port is free", || {
        verlet_core::link::serial::open(&board.path, BAUD).is_ok()
    });
}

#[test]
fn a_lost_board_fails_watches_and_jobs_and_the_daemon_forgets_the_session() {
    let mut board = Board::start();
    let host = Host::new();
    let client = host.client();
    // A kept session outlives its administrator, not its board.
    let attached = client
        .attach(serial(&board.path, BAUD), Access::User, true)
        .unwrap();
    let session = client.open(attached.id).unwrap();
    let mut live = watch(&session);
    sample(&mut live);
    let file = recording_path();
    let mut job = session
        .start_recording(&file, record_ticks(), None)
        .unwrap();
    eventually("the job has samples", || {
        session.recording(job.id).unwrap().stats.samples > 0
    });

    board.unplug();
    let error = end(&mut live);
    assert_eq!(error.code(), "source_failed");
    assert!(error.message().contains("link I/O failed"), "{error}");
    eventually("the daemon forgets the session", || {
        client.sessions().unwrap().is_empty()
    });
    assert_eq!(code(session.read(&id("loop.ticks"))), "disconnected");
    assert_eq!(code(session.status()), "disconnected");
    assert_eq!(code(client.open(attached.id)), "unknown_session");

    // The job reports the loss and keeps what it captured.
    let deadline = Instant::now() + WAIT;
    while job.state == RecordingState::Running {
        assert!(Instant::now() < deadline, "the job never ended");
        thread::sleep(Duration::from_millis(5));
        job = match session.recording(job.id) {
            Ok(job) => job,
            Err(_) => break,
        };
    }
    if let RecordingState::Failed(error) = &job.state {
        assert_eq!(error.code(), "source_failed");
    }
    eventually("the writer has closed the file", || {
        verlet_recording::Recording::open(&file).is_ok()
    });
    let recording = verlet_recording::Recording::open(&file).unwrap();
    assert_eq!(recording.streams()[0].source, Source::Runtime);
    std::fs::remove_file(&file).unwrap();

    // Reconnecting is explicit. Nothing answers on what is left of the port.
    let again = client.attach(serial(&board.path, BAUD), Access::User, true);
    assert_ne!(code(again), "port_busy");
    assert!(client.sessions().unwrap().is_empty());
}

async fn send(stream: &mut DuplexStream, message: &impl Message) {
    let bytes = message.encode_to_vec();
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .await
        .unwrap();
    stream.write_all(&bytes).await.unwrap();
}

async fn receive<M: Message + Default>(stream: &mut DuplexStream) -> Option<M> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await.ok()?;
    let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
    stream.read_exact(&mut bytes).await.ok()?;
    Some(M::decode(bytes.as_slice()).unwrap())
}

/// Sends one request as a client of the real daemon and returns the reply.
async fn ask(stream: &mut DuplexStream, id: u64, body: &impl Message) -> pb::reply::Body {
    // A request is its ID and one body field.
    send(stream, body).await;
    loop {
        let message: pb::Message = receive(stream).await.unwrap();
        if let Some(pb::message::Body::Reply(reply)) = message.body {
            assert_eq!(reply.id, id);
            return reply.body.unwrap();
        }
    }
}

fn attach_request(id: u64, serial: pb::Serial) -> pb::Request {
    pb::Request {
        id,
        body: Some(pb::request::Body::Attach(pb::Attach {
            access: "user".into(),
            keep: false,
            target: Some(pb::attach::Target::Serial(serial)),
        })),
    }
}

fn failure(body: pb::reply::Body) -> String {
    match body {
        pb::reply::Body::Error(failure) => failure.code,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn invalid_serial_requests_fail_closed_on_both_sides_of_the_socket() {
    let board = Board::start();
    let host = Host::new();
    let client = host.client();

    // The client refuses these without asking the daemon.
    for (path, baud, expected) in [
        ("", BAUD, "invalid_port"),
        ("/dev/tty\0", BAUD, "invalid_port"),
        (board.path.as_str(), 0, "invalid_baud"),
        (board.path.as_str(), 100, "invalid_baud"),
        (board.path.as_str(), 12_000_001, "invalid_baud"),
    ] {
        let result = client.attach(serial(path, baud), Access::User, false);
        assert_eq!(code(result), expected, "{path:?} at {baud}");
    }
    // A private session cannot outlive its connection, whatever its target.
    let kept = client.attach(serial(&board.path, BAUD), Access::Private, true);
    assert_eq!(code(kept), "invalid_request");

    // The daemon refuses the same requests from a client that sends them.
    let mut raw = host.pipe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let hello = pb::Hello {
            protocol: PROTOCOL.into(),
            build: "test".into(),
        };
        send(&mut raw, &hello).await;
        let welcome: pb::Welcome = receive(&mut raw).await.unwrap();
        assert_eq!(welcome.build, BUILD);
        let wire = |target: &str, path: &str, baud| pb::Serial {
            target: target.into(),
            path: path.into(),
            baud,
        };
        for (number, (request, expected)) in [
            (wire("", &board.path, BAUD), "invalid_metadata"),
            (wire("bench", "", BAUD), "invalid_port"),
            (wire("bench", "/dev/tty\0", BAUD), "invalid_port"),
            (wire("bench", &board.path, 0), "invalid_baud"),
            (wire("bench", &board.path, u32::MAX), "invalid_baud"),
            (
                wire("bench", "/dev/verlet-no-such-port", BAUD),
                "port_not_found",
            ),
            (wire("bench", "/dev/null", BAUD), "port_failed"),
        ]
        .into_iter()
        .enumerate()
        {
            let id = number as u64 + 1;
            let reply = ask(&mut raw, id, &attach_request(id, request.clone())).await;
            assert_eq!(failure(reply), expected, "{request:?}");
        }
    });
    assert!(client.sessions().unwrap().is_empty());

    // A port with nothing behind it answers no request. The attachment
    // fails and the port stays free for the next one.
    board.mute(true);
    let silent = client.attach(serial(&board.path, BAUD), Access::User, false);
    assert_eq!(code(silent), "no_reply");
    assert!(client.sessions().unwrap().is_empty());
    board.mute(false);
    let attached = client
        .attach(serial(&board.path, BAUD), Access::User, false)
        .unwrap();
    client.detach(attached.id).unwrap();
    assert!(client.sessions().unwrap().is_empty());
}

/// The attach request as a daemon from before raw consoles reads it.
#[derive(Clone, PartialEq, prost::Message)]
struct OldRequest {
    #[prost(uint64, tag = "1")]
    id: u64,
    #[prost(message, optional, tag = "3")]
    attach: Option<OldAttach>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct OldAttach {
    #[prost(string, tag = "1")]
    access: String,
    #[prost(bool, tag = "2")]
    keep: bool,
    #[prost(message, optional, tag = "3")]
    mock: Option<pb::Mock>,
    #[prost(message, optional, tag = "4")]
    swd: Option<pb::Swd>,
    #[prost(message, optional, tag = "5")]
    serial: Option<pb::Serial>,
}

/// A daemon that answers every attach request with `answer`.
fn old_daemon(
    answer: impl Fn(&OldAttach) -> pb::reply::Body + Send + 'static,
) -> (DuplexStream, thread::JoinHandle<Vec<pb::Request>>) {
    let (near, mut far) = tokio::io::duplex(64 * 1024);
    let daemon = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let _hello: pb::Hello = receive(&mut far).await.unwrap();
            let welcome = pb::Welcome {
                protocol: PROTOCOL.into(),
                build: "0.0.1-old".into(),
                instance: verlet_daemon::Uuid::new_v4().to_string(),
            };
            send(&mut far, &welcome).await;
            let mut seen = Vec::new();
            loop {
                let mut length = [0; 4];
                if far.read_exact(&mut length).await.is_err() {
                    return seen;
                }
                let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
                far.read_exact(&mut bytes).await.unwrap();
                seen.push(pb::Request::decode(bytes.as_slice()).unwrap());
                let old = OldRequest::decode(bytes.as_slice()).unwrap();
                let body = match &old.attach {
                    Some(attach) => answer(attach),
                    None => pb::reply::Body::Done(pb::Done {}),
                };
                let reply = pb::Message {
                    body: Some(pb::message::Body::Reply(pb::Reply {
                        id: old.id,
                        body: Some(body),
                    })),
                };
                send(&mut far, &reply).await;
            }
        })
    });
    (near, daemon)
}

#[test]
fn an_older_daemon_cannot_take_a_serial_attachment_for_another_transport() {
    // This build answers a request with no target the way the old one does.
    let no_target = {
        let host = Host::new();
        let mut raw = host.pipe();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let hello = pb::Hello {
                protocol: PROTOCOL.into(),
                build: "test".into(),
            };
            send(&mut raw, &hello).await;
            let _: pb::Welcome = receive(&mut raw).await.unwrap();
            let request = OldRequest {
                id: 1,
                attach: Some(OldAttach {
                    access: "user".into(),
                    ..OldAttach::default()
                }),
            };
            ask(&mut raw, 1, &request).await
        })
    };
    assert_eq!(failure(no_target.clone()), "invalid_request");

    // A runtime-only daemon must never send a handshake for a raw console.
    let missing = no_target.clone();
    let (stream, daemon) = old_daemon(move |attach| {
        assert!(attach.mock.is_none() && attach.swd.is_none() && attach.serial.is_none());
        missing.clone()
    });
    let client = verlet_daemon::connect_over(stream).unwrap();
    let raw = Attach::SerialConsole {
        target: "bench".parse().unwrap(),
        path: "/dev/ttyUSB0".into(),
        baud: 115200,
    };
    assert_eq!(
        code(client.attach(raw, Access::User, false)),
        "unsupported_target"
    );
    drop(client);
    assert_eq!(daemon.join().unwrap().len(), 1);

    // A daemon without profiles must not attach the demo in their place.
    let missing = no_target.clone();
    let (stream, daemon) = old_daemon(move |attach| {
        assert!(attach.mock.is_none() && attach.swd.is_none() && attach.serial.is_none());
        missing.clone()
    });
    let client = verlet_daemon::connect_over(stream).unwrap();
    let profile = Attach::MockProfile("[target]\nid = \"a\"".into());
    let refused = client.attach(profile, Access::User, false).unwrap_err();
    assert_eq!(refused.code(), "unsupported_target");
    assert!(refused.message().contains("mock profiles"), "{refused}");
    drop(client);
    assert_eq!(daemon.join().unwrap().len(), 1);

    // A daemon predating serial support sees neither mock nor SWD.
    let (stream, daemon) = old_daemon(move |attach| {
        assert_eq!((&attach.mock, &attach.swd), (&None, &None));
        no_target.clone()
    });
    let client = verlet_daemon::connect_over(stream).unwrap();
    let refused = client
        .attach(serial("/dev/ttyUSB0", BAUD), Access::User, false)
        .unwrap_err();
    assert_eq!(refused.code(), "unsupported_target");
    assert!(refused.message().contains("0.0.1-old"), "{refused}");
    drop(client);
    assert_eq!(daemon.join().unwrap().len(), 1);

    // A daemon that attaches something else gets that session detached.
    let (stream, daemon) = old_daemon(|_| {
        pb::reply::Body::Attached(pb::Attached {
            session: Some(pb::SessionRef {
                instance: verlet_daemon::Uuid::from_u128(7).to_string(),
                number: 1,
            }),
            token: vec![0; 16],
            target: Some(pb::Target {
                id: "bench".into(),
                device: "probe".into(),
                interface: "debug".into(),
                transport: "swd".into(),
            }),
        })
    });
    let client = verlet_daemon::connect_over(stream).unwrap();
    let refused = client.attach(serial("/dev/ttyUSB0", BAUD), Access::User, false);
    assert_eq!(code(refused), "unsupported_target");
    drop(client);
    let seen = daemon.join().unwrap();
    assert!(matches!(seen[0].body, Some(pb::request::Body::Attach(_))));
    let Some(pb::request::Body::Detach(detach)) = &seen[1].body else {
        panic!("expected the client to detach, got {:?}", seen[1])
    };
    assert_eq!(detach.session.as_ref().unwrap().number, 1);
    assert_eq!(seen.len(), 2);
}
