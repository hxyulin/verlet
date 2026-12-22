//! The runtime owns a serial port and shares the firmware link behind it.
//! The port is a pseudo terminal with a firmware runtime on its far end.
#![cfg(all(unix, feature = "serial"))]

use std::time::{Duration, Instant};

use verlet_core::link::serial::{self, DEFAULT_BAUD};
use verlet_core::{
    Acquisition, CapabilityId, ClockSource, Device, Interface, Operation, Receive, Runtime,
    RuntimeError, Session, SessionId, Source, Transport, Value, Watch, WatchEvent,
};

mod support {
    pub mod board;
}
use support::board::{BOOT_ID, Board, TICK_US};

const WAIT: Duration = Duration::from_secs(5);

fn id(name: &str) -> CapabilityId {
    name.parse().unwrap()
}

fn attach(runtime: &Runtime, board: &Board) -> Result<SessionId, RuntimeError> {
    runtime.attach_serial("bench".parse().unwrap(), &board.path, DEFAULT_BAUD)
}

fn code<T>(result: Result<T, RuntimeError>) -> &'static str {
    match result {
        Ok(_) => panic!("expected a failure"),
        Err(error) => error.code(),
    }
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

/// Polls until `done`, for a worker that finishes on its own thread.
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn retired(runtime: &Runtime) -> bool {
    runtime.client().sessions().unwrap().is_empty()
}

#[test]
fn two_clients_share_one_port_with_target_time_and_no_elf() {
    let board = Board::start();
    let runtime = Runtime::new();
    let sid = attach(&runtime, &board).unwrap();
    let session = runtime.client().open(sid).unwrap();

    // The identity is the one the caller and the route supply.
    assert_eq!(session.id(), Some(sid));
    assert_eq!(session.target().id.as_str(), "bench");
    let connection = session.target().connection;
    assert_eq!(connection.device, Device::Serial);
    assert_eq!(connection.interface, Interface::Runtime);
    assert_eq!(connection.transport, Transport::Usart);
    assert_eq!(
        runtime.client().devices().unwrap(),
        [(sid, connection)],
        "discovery lists the port once"
    );

    // The catalog comes from the board, with runtime bindings only.
    let names: Vec<_> = session.capabilities().map(|c| c.id.as_str()).collect();
    assert_eq!(names, ["motor.speed", "loop.ticks"]);
    for (_, bindings) in session.discovery() {
        for binding in bindings {
            assert_eq!(binding.source, Source::Runtime);
            assert_eq!(binding.id.as_str(), "runtime");
            if binding.operation == Operation::Subscribe {
                let spec = binding.subscription.as_ref().unwrap();
                assert_eq!(spec.acquisition, Acquisition::Stream);
                assert_eq!(spec.clock, ClockSource::Target);
            }
        }
    }
    let status = session.link_status().unwrap();
    assert_eq!(status.info.boot_id, BOOT_ID);
    assert_eq!(u64::from(status.info.tick_us), TICK_US);

    // A read carries the target time of its reply.
    let reading = session.read(&id("loop.ticks")).unwrap();
    assert_eq!(
        (reading.source, reading.clock),
        (Source::Runtime, ClockSource::Target)
    );
    let Value::U32(ticks) = reading.value else {
        panic!("expected a counter")
    };
    assert!(reading.time_us.abs_diff(u64::from(ticks) * TICK_US) <= 2 * TICK_US);

    // Two handles watch one stream. Each sample carries the tick it was taken at.
    let other = runtime.client().open(sid).unwrap();
    let mut first = session.watch(&id("loop.ticks"), 100).unwrap();
    let mut second = other.watch(&id("loop.ticks"), 100).unwrap();
    assert_eq!(first.clock_source(), ClockSource::Target);
    let mut last = 0;
    for _ in 0..20 {
        let (time_us, ticks) = sample(&mut first);
        assert_eq!(time_us, u64::from(ticks) * TICK_US);
        assert!(time_us > last);
        last = time_us;
    }
    let (time_us, ticks) = sample(&mut second);
    assert_eq!(time_us, u64::from(ticks) * TICK_US);
    // A read from one client does not disturb the other's stream.
    for _ in 0..20 {
        other.read(&id("motor.speed")).unwrap();
    }
    sample(&mut first);

    // One owner per port, in this runtime and in any other.
    assert_eq!(code(attach(&runtime, &board)), "port_busy");
    assert_eq!(code(attach(&Runtime::new(), &board)), "port_busy");
    assert_eq!(
        serial::open(&board.path, DEFAULT_BAUD).unwrap_err().code(),
        "port_busy"
    );
    assert_eq!(runtime.client().sessions().unwrap().len(), 1);

    // Detaching ends the watches, closes the port and retires the session.
    runtime.detach(sid).unwrap();
    assert_eq!(end(&mut first).code(), "disconnected");
    assert_eq!(end(&mut second).code(), "disconnected");
    eventually("the worker retires the session", || retired(&runtime));
    assert!(session.read(&id("loop.ticks")).is_err());
    assert!(runtime.client().open(sid).is_err());

    // A new attachment waits out the lease of the one that left.
    let next = attach(&runtime, &board).unwrap();
    assert_ne!(next, sid);
    let session = runtime.client().open(next).unwrap();
    sample(&mut session.watch(&id("loop.ticks"), 10).unwrap());
    runtime.shutdown().unwrap();
}

fn watching(runtime: &Runtime, board: &Board) -> (Session, Watch) {
    let sid = attach(runtime, board).unwrap();
    let session = runtime.client().open(sid).unwrap();
    let mut watch = session.watch(&id("loop.ticks"), 100).unwrap();
    sample(&mut watch);
    (session, watch)
}

/// Drains a watch to its terminal error.
fn end(watch: &mut Watch) -> verlet_core::Error {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < WAIT, "the watch never ended");
        match watch.recv_timeout(WAIT) {
            Ok(Receive::Event(_) | Receive::TimedOut) => {}
            Ok(Receive::Closed) => panic!("a lost link ends a watch with an error"),
            Err(error) => return error,
        }
    }
}

#[test]
fn pulling_the_cable_ends_every_watch_and_releases_the_port() {
    let mut board = Board::start();
    let runtime = Runtime::new();
    let (session, mut watch) = watching(&runtime, &board);
    board.unplug();
    // The watch ends once, with the reason the link gave.
    let error = end(&mut watch);
    assert_eq!(error.code(), "source_failed");
    assert!(error.to_string().contains("link I/O failed"), "{error}");
    eventually("the worker retires the session", || retired(&runtime));
    assert_eq!(
        session.read(&id("loop.ticks")).unwrap_err().code(),
        "disconnected"
    );
    assert!(session.watch(&id("loop.ticks"), 100).is_err());
    // The port is free again. What is left of it no longer answers.
    assert_ne!(code(attach(&runtime, &board)), "port_busy");
    assert!(retired(&runtime));
}

#[test]
fn a_board_that_stops_answering_loses_its_session_after_the_lease() {
    let board = Board::start();
    let runtime = Runtime::new();
    let (_session, mut watch) = watching(&runtime, &board);
    board.mute(true);
    // Samples still arrive until the host gives up on the lease.
    let error = end(&mut watch);
    assert_eq!(error.code(), "source_failed");
    assert!(error.to_string().contains("lease"), "{error}");
    eventually("the worker retires the session", || retired(&runtime));
}

#[test]
fn a_silent_port_fails_the_attach_and_stays_free() {
    let board = Board::start();
    let runtime = Runtime::new();
    board.mute(true);
    let started = Instant::now();
    assert_eq!(code(attach(&runtime, &board)), "no_reply");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(retired(&runtime));
    board.mute(false);
    let sid = attach(&runtime, &board).unwrap();
    assert!(runtime.client().open(sid).is_ok());
}

#[test]
fn invalid_ports_and_rates_publish_nothing() {
    let runtime = Runtime::new();
    let target = || "bench".parse().unwrap();
    for (path, baud, expected) in [
        ("", DEFAULT_BAUD, "invalid_port"),
        ("/dev/tty\0", DEFAULT_BAUD, "invalid_port"),
        ("/dev/verlet-no-such-port", 0, "invalid_baud"),
        ("/dev/verlet-no-such-port", 100, "invalid_baud"),
        ("/dev/verlet-no-such-port", DEFAULT_BAUD, "port_not_found"),
        ("/dev/null", DEFAULT_BAUD, "port_failed"),
    ] {
        let result = runtime.attach_serial(target(), path, baud);
        assert_eq!(code(result), expected, "{path:?} at {baud}");
    }
    assert!(retired(&runtime));
}

#[test]
fn raw_console_has_one_receiver_and_never_negotiates_a_link() {
    use serialport::{SerialPort as _, TTYPort};
    use std::io::Write as _;
    use verlet_core::{CONSOLE_HISTORY_BYTES, SessionAction};

    let (mut cable, host) = TTYPort::pair().unwrap();
    let path = host.name().unwrap();
    drop(host);
    let runtime = Runtime::new();
    let open = || runtime.attach_serial_console("logs".parse().unwrap(), &path, 115200);
    let sid = open().unwrap();
    let first = runtime.client().open(sid).unwrap();
    let second = runtime.client().open(sid).unwrap();
    assert_eq!(first.target().connection.interface, Interface::Console);
    assert_eq!(first.discovery().count(), 0);
    assert_eq!(
        first.capability_map().actions,
        [SessionAction::ReadSerial {
            baud: 115200,
            closed: false
        }]
    );
    assert!(first.read_serial(0).unwrap().bytes.is_empty());
    assert!(first.read_serial(1).is_err());
    assert!(first.drain_trace(1).is_err());
    assert_eq!(code(open()), "port_busy");
    assert_eq!(
        code(runtime.attach_serial("other".parse().unwrap(), &path, DEFAULT_BAUD)),
        "port_busy"
    );
    assert_eq!(cable.bytes_to_read().unwrap(), 0);

    // Feed in small blocks, keeping one reader current while the other lags.
    let mut cursor = 0;
    for i in 0..=CONSOLE_HISTORY_BYTES / 1024 {
        cable.write_all(&[i as u8; 1024]).unwrap();
        let end = cursor + 1024;
        eventually("reader caught up", || {
            let chunk = first.read_serial(cursor).unwrap();
            assert_eq!(chunk.offset, cursor);
            assert!(chunk.bytes.iter().all(|&b| b == i as u8));
            cursor += chunk.bytes.len() as u64;
            cursor == end
        });
    }
    let late = second.read_serial(0).unwrap();
    assert_eq!(late.offset, 1024);
    assert_eq!(late.bytes[0], 1);
    assert_eq!(first.read_serial(0).unwrap(), late);
    assert_eq!(cable.bytes_to_read().unwrap(), 0);
    runtime.detach(sid).unwrap();
    // Reopen before the previous worker has necessarily finished its last read.
    let fresh = runtime.client().open(open().unwrap()).unwrap();
    assert!(first.read_serial(0).is_err());
    assert!(fresh.read_serial(0).unwrap().bytes.is_empty());
    drop(cable);
    eventually("lost console retired", || retired(&runtime));
    assert!(fresh.read_serial(0).is_err());
}
