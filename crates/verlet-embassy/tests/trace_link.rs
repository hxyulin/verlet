//! A real profiler behind the firmware runtime, drained by a host session
//! through an in-memory byte pipe. No executor and no hardware.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use verlet_core::link::{self, Attached, Pipe, TRACE_BATCH};
use verlet_core::{
    CapabilityId, Connection, Device, Error, GapReason, Interface, Session, Target, TraceRecord,
    Transport, WatchEvent,
};
use verlet_embassy::trace::{Event, Kind, Label, Profiler};
use verlet_firmware::runtime::{Config, FramedPort, Runtime, Sampler, Trace, frame, wire};

verlet_firmware::capabilities! {
    "trace.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
}

verlet_firmware::expose! {
    static CATALOG;
    "trace.ticks": [read, subscribe];
}

const CONTROL_TASK: u32 = 0x2000_0100;
const LINK_TASK: u32 = 0x2000_0200;
const THREAD: u32 = 0x2000_1000;

static CONTROL: Label = Label {
    name: "control",
    period_us: Some(1_000),
    deadline_us: Some(800),
};

/// The firmware and its cable on one virtual clock. Time passes only while
/// the host waits, one control tick per millisecond.
struct Board {
    sampler: Sampler<'static>,
    port: FramedPort<'static>,
    target_us: u64,
    line: VecDeque<u8>,
    partial: Vec<u8>,
    /// The next trace reply never reaches the host.
    drop_trace_reply: bool,
}

impl Board {
    fn transmit(&mut self) {
        self.port.poll(self.target_us);
        loop {
            let pending = self.port.pending().to_vec();
            if pending.is_empty() {
                break;
            }
            self.port.advance(pending.len());
            for byte in pending {
                self.partial.push(byte);
                if byte != 0 {
                    continue;
                }
                let sent = std::mem::take(&mut self.partial);
                let mut copy = sent[..sent.len() - 1].to_vec();
                let trace = frame::decode(&mut copy)
                    .is_ok_and(|message| message[0] == wire::TRACE | wire::REPLY);
                if trace && std::mem::take(&mut self.drop_trace_reply) {
                    continue;
                }
                self.line.extend(&sent);
            }
        }
    }
}

struct Cable(Arc<Mutex<Board>>);

impl Pipe for Cable {
    async fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut board = self.0.lock().unwrap();
        let now = board.target_us;
        board.port.receive(bytes, now);
        Ok(())
    }

    async fn read(&mut self, buffer: &mut [u8], wait: Duration) -> std::io::Result<usize> {
        let mut board = self.0.lock().unwrap();
        let mut waited = Duration::ZERO;
        loop {
            board.transmit();
            let count = buffer.len().min(board.line.len());
            if count != 0 {
                for (slot, byte) in buffer.iter_mut().zip(board.line.drain(..count)) {
                    *slot = byte;
                }
                return Ok(count);
            }
            if waited >= wait {
                return Ok(0);
            }
            board.target_us += 1_000;
            TICKS.publish((board.target_us / 1_000) as u32);
            let now = board.target_us;
            board.sampler.sample(now);
            waited += Duration::from_millis(1);
        }
    }

    fn elapsed(&self) -> Duration {
        Duration::from_micros(self.0.lock().unwrap().target_us)
    }
}

struct Bench {
    board: Arc<Mutex<Board>>,
    link: Attached<Cable>,
    session: Session,
}

fn bench(trace: Option<&'static dyn Trace>) -> Bench {
    // A leaked box stands in for the firmware's static storage.
    let runtime = Box::leak(Box::new(Runtime::<4, 1024>::new(
        &CATALOG,
        Config {
            tick_us: 1_000,
            trace,
            ..Config::DEFAULT
        },
    )));
    let (sampler, port) = runtime.split();
    let board = Arc::new(Mutex::new(Board {
        sampler,
        port: FramedPort::new(port),
        target_us: 0,
        line: VecDeque::new(),
        partial: Vec::new(),
        drop_trace_reply: false,
    }));
    let target = Target {
        id: "bench".parse().unwrap(),
        connection: Connection {
            device: Device::Mock,
            interface: Interface::Virtual,
            transport: Transport::InProcess,
        },
    };
    let link = link::attach(Cable(Arc::clone(&board)), target).unwrap();
    let session = link.open().unwrap();
    Bench {
        board,
        link,
        session,
    }
}

fn event(time_us: u64, kind: Kind) -> TraceRecord {
    let executor = match kind {
        Kind::Lost(_) => 0,
        _ => THREAD,
    };
    TraceRecord::Event(Event {
        time_us,
        executor,
        kind,
    })
}

fn feed<const T: usize, const E: usize>(profiler: &Profiler<T, E>, steps: &[(u64, Kind)]) {
    for &(time, kind) in steps {
        profiler.record(Some(time), THREAD, kind);
    }
}

fn ticks() -> CapabilityId {
    "trace.ticks".parse().unwrap()
}

#[test]
fn the_longest_label_leaves_the_event_ring_readable_on_the_smallest_link() {
    let profiler = Profiler::<1, 4>::new();
    profiler.label(
        CONTROL_TASK,
        &Label {
            name: "controller_with_a_name_longer_than_one_frame",
            period_us: Some(1_000),
            deadline_us: Some(800),
        },
    );
    profiler.record(Some(1), THREAD, Kind::Ready(CONTROL_TASK));
    // The smallest legal message holds exactly the HELLO reply.
    let mut data = [0; wire::INFO_LEN - wire::TRACE_HEADER];
    assert_eq!(profiler.drain(true, 2, &mut data), (data.len(), 1));
    assert_eq!(profiler.drain(false, 2, &mut data).1, 1);
}

#[test]
fn a_session_drains_labels_events_and_loss_beside_a_watch() {
    let profiler: &'static Profiler<4, 1024> = Box::leak(Box::new(Profiler::new()));
    profiler.label(CONTROL_TASK, &CONTROL);
    // Before the clock starts, and long before any host attaches.
    profiler.record(None, THREAD, Kind::Spawn(CONTROL_TASK));
    profiler.record(None, THREAD, Kind::Spawn(LINK_TASK));
    while profiler.pop_event().is_some() {}

    let bench = bench(Some(profiler));
    let mut watch = bench.session.watch(&ticks(), 1_000).unwrap();
    let drain = |limit| bench.session.drain_trace(limit).unwrap();
    let control = TraceRecord::Task {
        task: CONTROL_TASK,
        name: "control".into(),
        period_us: Some(1_000),
        deadline_us: Some(800),
    };

    // A late host still learns the label of a task that runs.
    let poll = [
        (100, Kind::Ready(CONTROL_TASK)),
        (110, Kind::PollStart),
        (120, Kind::PollBegin(CONTROL_TASK)),
        (150, Kind::PollEnd(CONTROL_TASK)),
        (151, Kind::ExecutorIdle),
    ];
    feed(profiler, &poll);
    let mut expected = vec![control.clone()];
    expected.extend(poll.map(|(time, kind)| event(time, kind)));
    assert_eq!(drain(64), expected);
    assert_eq!(drain(64), []);
    assert_eq!(drain(0), []);

    // The label of a new lifetime follows its spawn.
    feed(profiler, &[(200, Kind::End(CONTROL_TASK))]);
    profiler.label(CONTROL_TASK, &CONTROL);
    feed(profiler, &[(210, Kind::Spawn(CONTROL_TASK))]);
    assert_eq!(
        drain(64),
        [
            event(200, Kind::End(CONTROL_TASK)),
            event(210, Kind::Spawn(CONTROL_TASK)),
            control.clone(),
        ]
    );

    // The ring overwrites six events. Each call stays inside its limit.
    for at in 0..1_030 {
        feed(profiler, &[(300 + at, Kind::Ready(CONTROL_TASK))]);
    }
    let first = drain(10);
    assert_eq!(first.len(), 10);
    assert_eq!(first[0], event(305, Kind::Lost(6)));
    assert_eq!(first[1], event(306, Kind::Ready(CONTROL_TASK)));
    assert_eq!(drain(u16::MAX).len(), usize::from(TRACE_BATCH));
    let rest = drain(u16::MAX);
    assert_eq!(rest.len(), 1_025 - 10 - usize::from(TRACE_BATCH));
    assert_eq!(rest.last(), Some(&event(1_329, Kind::Ready(CONTROL_TASK))));
    assert_eq!(drain(u16::MAX), []);

    // A reply that the cable loses is counted, and the labels come again.
    feed(
        profiler,
        &poll.map(|(time, kind)| (time + 2_000, kind))[..3],
    );
    bench.board.lock().unwrap().drop_trace_reply = true;
    assert_eq!(drain(64), [event(1_329, Kind::Lost(3)), control.clone()]);

    // A second reader asks for the labels once.
    bench.session.rewind_trace().unwrap();
    assert_eq!(drain(64), [control]);

    // Serving the link queues nothing once its task is muted.
    profiler.mute(LINK_TASK);
    feed(
        profiler,
        &[
            (3_000, Kind::Ready(LINK_TASK)),
            (3_001, Kind::PollStart),
            (3_002, Kind::PollBegin(LINK_TASK)),
            (3_003, Kind::PollEnd(LINK_TASK)),
            (3_004, Kind::ExecutorIdle),
        ],
    );
    assert_eq!(drain(64), []);
    feed(
        profiler,
        &[
            (3_010, Kind::PollStart),
            (3_011, Kind::PollBegin(LINK_TASK)),
            (3_012, Kind::PollEnd(LINK_TASK)),
            (3_013, Kind::PollBegin(CONTROL_TASK)),
            (3_014, Kind::PollEnd(CONTROL_TASK)),
            (3_015, Kind::ExecutorIdle),
        ],
    );
    assert_eq!(
        drain(64),
        [
            event(3_013, Kind::PollStart),
            event(3_013, Kind::PollBegin(CONTROL_TASK)),
            event(3_014, Kind::PollEnd(CONTROL_TASK)),
            event(3_015, Kind::ExecutorIdle),
        ]
    );
    assert_eq!(profiler.find(LINK_TASK).unwrap().polls, 2);

    // The link delivered every tick meanwhile, and a read still answers.
    // This thread read the watch late, which is the only gap allowed.
    bench.link.service(Duration::from_millis(20)).unwrap();
    let mut next = 0;
    while let Some(event) = watch.poll().unwrap() {
        match event {
            WatchEvent::Sample(sample) => {
                assert_eq!(sample.sequence, next);
                next += 1;
            }
            WatchEvent::Gap {
                sequence,
                count,
                reason,
                ..
            } => {
                assert_eq!((sequence, reason), (next, GapReason::BufferOverrun));
                next += count;
            }
        }
    }
    assert!(next > 400, "{next} observations");
    bench.session.read(&ticks()).unwrap();
}

#[test]
fn firmware_without_a_profiler_refuses_and_keeps_serving() {
    let bench = bench(None);
    for _ in 0..2 {
        assert_eq!(bench.session.drain_trace(8), Err(Error::TraceUnsupported));
    }
    assert_eq!(Error::TraceUnsupported.code(), "trace_unsupported");
    bench.session.read(&ticks()).unwrap();
    bench.link.service(Duration::from_millis(5)).unwrap();
}
