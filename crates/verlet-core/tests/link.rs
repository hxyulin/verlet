//! Links the firmware runtime and the host driver through an in-memory byte
//! pipe. No ELF, no probe and no hardware take part.
#![cfg(feature = "link")]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::Duration;

use verlet_core::link::{self, Attached, Driven, LinkError, Pipe};
use verlet_core::{
    Acquisition, CapabilityId, ClockSource, Connection, Descriptor, Device, Error, Interface,
    Limits, Operation, Role, ScalarType, Session, Signature, Source, SourceError, Target,
    Transport, Value, Watch, WatchEvent, wait,
};
use verlet_firmware::runtime::{Config, FramedPort, Runtime, Sampler, frame, wire};
use verlet_firmware::swd::{BootControl, BootMailbox, Identity};

verlet_firmware::capabilities! {
    "motor.speed": f32 { roles: [signal], unit: "rad/s", operations: [read, subscribe],
        mirror: static SPEED [read, subscribe], }
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
    "motor.saturated": bool { roles: [signal], operations: [read, subscribe],
        mirror: static SATURATED [read], }
    "motor.hidden": i16 { roles: [signal], operations: [read, subscribe],
        mirror: static HIDDEN [read, subscribe], }
}

verlet_firmware::swd_parameters! {
    static SWD;
    fn start_parameters();
    KP: "motor.kp": f32 = 0.5, range = 0.0..=2.0, unit = "A/(rad/s)";
    SIGN: "motor.sign": f32 = -1.0, either = [-1.0, 1.0];
}

// What a host on the cable may use. `motor.hidden` is not listed.
verlet_firmware::expose! {
    static CATALOG;
    "motor.speed": [read, subscribe];
    "loop.ticks": [read, subscribe];
    "motor.saturated": [read, subscribe];
    "motor.kp": [read, subscribe];
    "motor.sign": [read];
}

const TICK: Duration = Duration::from_millis(1);

/// What the cable does with one frame on its way to the host.
enum Fate {
    Pass,
    Drop,
    Twice,
    /// The first half arrives, with no delimiter.
    Cut,
}

type Filter = dyn FnMut(&[u8]) -> Fate + Send;

/// The firmware and the cable, on one virtual clock. Host time passes only
/// while the host waits, one control tick per millisecond.
struct Board {
    sampler: Sampler<'static>,
    port: FramedPort<'static>,
    target_us: u64,
    host: Duration,
    ticks: u32,
    /// Bytes the device has sent and the host has not read.
    line: VecDeque<u8>,
    partial: Vec<u8>,
    fate: Box<Filter>,
    /// The host side takes nothing, so the device cannot transmit.
    stalled: bool,
    unplugged: bool,
    /// Kinds of the requests the host has sent.
    requests: Vec<u8>,
    sniffer: frame::Decoder,
}

fn firmware(boot_id: u64) -> (Sampler<'static>, FramedPort<'static>) {
    static START: Once = Once::new();
    START.call_once(|| {
        Box::leak(Box::new(start_parameters()));
    });
    // Leaked boxes stand in for the firmware's static storage.
    let identity: &'static Identity = Box::leak(Box::new(Identity::empty()));
    let mailbox = Box::leak(Box::new(BootMailbox::empty()));
    Box::leak(Box::new(BootControl::new(mailbox, identity, boot_id, [])));
    let runtime = Box::leak(Box::new(Runtime::<4, 1024>::new(
        &CATALOG,
        Config {
            tick_us: 1_000,
            identity: Some(identity),
            ..Config::DEFAULT
        },
    )));
    let (sampler, port) = runtime.split();
    (sampler, FramedPort::new(port))
}

impl Board {
    /// One control tick. It publishes a counter and a value derived from it.
    fn step(&mut self) {
        self.target_us += 1_000;
        self.host += TICK;
        self.ticks += 1;
        TICKS.publish(self.ticks);
        SPEED.publish(self.ticks as f32 * 0.25);
        self.sampler.sample(self.target_us);
    }

    /// Moves what the device has to send onto the line, frame by frame.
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
                let fate = match frame::decode(&mut copy) {
                    Ok(message) => (self.fate)(message),
                    Err(_) => Fate::Pass,
                };
                match fate {
                    Fate::Pass => self.line.extend(&sent),
                    Fate::Drop => {}
                    Fate::Twice => self.line.extend(sent.iter().chain(&sent)),
                    Fate::Cut => self.line.extend(&sent[..sent.len() / 2]),
                }
            }
        }
    }

    /// The board restarts with a new boot ID. Its clock starts over.
    fn reset(&mut self, boot_id: u64) {
        (self.sampler, self.port) = firmware(boot_id);
        (self.target_us, self.ticks) = (0, 0);
    }
}

struct Cable(Arc<Mutex<Board>>);

impl Pipe for Cable {
    async fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let mut board = self.0.lock().unwrap();
        let board = &mut *board;
        if board.unplugged {
            return Err(std::io::Error::other("unplugged"));
        }
        for &byte in bytes {
            if let Some(Ok(message)) = board.sniffer.push(byte) {
                board.requests.push(message[0]);
            }
        }
        board.port.receive(bytes, board.target_us);
        Ok(())
    }

    async fn read(&mut self, buffer: &mut [u8], wait: Duration) -> std::io::Result<usize> {
        let mut board = self.0.lock().unwrap();
        let mut waited = Duration::ZERO;
        loop {
            if board.unplugged {
                return Err(std::io::Error::other("unplugged"));
            }
            if !board.stalled {
                board.transmit();
            }
            // A short read exercises frames split across reads.
            let count = buffer.len().min(board.line.len()).min(7);
            if count != 0 {
                for (slot, byte) in buffer.iter_mut().zip(board.line.drain(..count)) {
                    *slot = byte;
                }
                return Ok(count);
            }
            if waited >= wait {
                return Ok(0);
            }
            board.step();
            waited += TICK;
        }
    }

    fn elapsed(&self) -> Duration {
        self.0.lock().unwrap().host
    }
}

fn id(name: &str) -> CapabilityId {
    name.parse().unwrap()
}

fn target() -> Target {
    Target {
        id: "bench".parse().unwrap(),
        connection: Connection {
            device: Device::Mock,
            interface: Interface::Virtual,
            transport: Transport::InProcess,
        },
    }
}

/// One reader and everything it has seen.
struct Tap {
    watch: Watch,
    events: Vec<WatchEvent>,
    error: Option<Error>,
}

impl Tap {
    fn drain(&mut self) {
        while self.error.is_none() {
            match self.watch.poll() {
                Ok(Some(event)) => self.events.push(event),
                Ok(None) => break,
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn samples(&self) -> Vec<(u64, u64, &Value)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                WatchEvent::Sample(sample) => {
                    Some((sample.sequence, sample.time_us, &sample.value))
                }
                WatchEvent::Gap { .. } => None,
            })
            .collect()
    }

    /// Sequence, count and time of each gap.
    fn gaps(&self) -> Vec<(u64, u64, u64)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                WatchEvent::Gap {
                    sequence,
                    count,
                    time_us,
                    reason,
                } => {
                    assert_eq!(reason.code(), "sample_gap");
                    Some((*sequence, *count, *time_us))
                }
                WatchEvent::Sample(_) => None,
            })
            .collect()
    }

    /// Every observation is a sample or inside a gap, in order.
    fn assert_contiguous(&self) {
        let mut next = 0;
        for event in &self.events {
            match event {
                WatchEvent::Sample(sample) => {
                    assert_eq!(sample.sequence, next);
                    next += 1;
                }
                WatchEvent::Gap {
                    sequence, count, ..
                } => {
                    assert_eq!(*sequence, next);
                    next += count;
                }
            }
        }
    }

    /// The counter each sample carries matches the tick of its timestamp.
    fn assert_ticks_match_times(&self) {
        for (_, time_us, value) in self.samples() {
            assert_eq!(*value, Value::U32((time_us / 1_000) as u32));
        }
    }
}

struct Bench {
    board: Arc<Mutex<Board>>,
    link: Attached<Cable>,
    session: Session,
    _serial: MutexGuard<'static, ()>,
}

/// A running board with nothing on its cable yet. The mirrors are statics,
/// so one board runs at a time.
fn plugged() -> (MutexGuard<'static, ()>, Arc<Mutex<Board>>) {
    static SERIAL: Mutex<()> = Mutex::new(());
    let serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (sampler, port) = firmware(0xb007_0000_0000_0001);
    let board = Arc::new(Mutex::new(Board {
        sampler,
        port,
        target_us: 0,
        host: Duration::ZERO,
        ticks: 0,
        line: VecDeque::new(),
        partial: Vec::new(),
        fate: Box::new(|_| Fate::Pass),
        stalled: false,
        unplugged: false,
        requests: Vec::new(),
        sniffer: frame::Decoder::new(),
    }));
    for _ in 0..250 {
        board.lock().unwrap().step();
    }
    (serial, board)
}

impl Bench {
    fn new() -> Self {
        let (serial, board) = plugged();
        let link = link::attach(Cable(Arc::clone(&board)), target()).unwrap();
        let session = link.open().unwrap();
        Self {
            board,
            link,
            session,
            _serial: serial,
        }
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap()
    }

    fn tap(&self, name: &str, rate_hz: u32) -> Tap {
        Tap {
            watch: self.session.watch(&id(name), rate_hz).unwrap(),
            events: Vec::new(),
            error: None,
        }
    }

    /// The host services the link for `ms` of host time and the readers
    /// keep up with it.
    fn run(&self, ms: u64, taps: &mut [&mut Tap]) -> Result<(), LinkError> {
        let end = self.board().host + Duration::from_millis(ms);
        loop {
            let now = self.board().host;
            let result = match end.checked_sub(now) {
                Some(left) if !left.is_zero() => self.link.service(left.min(TICK * 5)),
                _ => return Ok(()),
            };
            taps.iter_mut().for_each(|tap| tap.drain());
            result?;
        }
    }

    /// The board runs with no host on the cable.
    fn alone(&self, ms: u64) {
        let mut board = self.board();
        for _ in 0..ms {
            board.step();
        }
    }

    fn count(&self, kind: u8) -> usize {
        self.board().requests.iter().filter(|&&k| k == kind).count()
    }
}

#[test]
fn inspecting_the_session_map_never_probes_the_serial_runtime() {
    use verlet_core::SessionAction;

    let (_serial, board) = plugged();
    let target = Target {
        connection: Connection {
            device: Device::Serial,
            interface: Interface::Runtime,
            transport: Transport::Usart,
        },
        ..target()
    };
    let link = link::attach(Cable(board.clone()), target).unwrap();
    let session = link.open().unwrap();
    let before = board.lock().unwrap().requests.len();
    for _ in 0..3 {
        let map = session.capability_map();
        assert_eq!(map.target, session.target());
        assert!(map.capabilities.eq(session.discovery()));
        assert!(map.actions.contains(&SessionAction::InspectLink));
        assert!(
            map.actions
                .iter()
                .any(|action| matches!(action, SessionAction::StartTaskTrace(_)))
        );
    }
    assert_eq!(board.lock().unwrap().requests.len(), before);
}

#[test]
fn trace_support_follows_device_replies_and_a_timeout_is_no_evidence() {
    use verlet_core::{ActionReason, SessionAction};

    let bench = Bench::new();
    let trace = || {
        let map = bench.session.capability_map();
        map.actions
            .into_iter()
            .find_map(|action| match action {
                SessionAction::StartTaskTrace(trace) => Some(trace),
                _ => None,
            })
            .unwrap()
    };
    // A local session has no reader slot to hold.
    assert_eq!((trace().supported(), trace().busy()), (None, false));
    assert_eq!(trace().reason(), Some(ActionReason::ProfilerUnchecked));

    // Zero records ask the board nothing, and so prove nothing.
    let before = bench.board().requests.len();
    assert!(bench.session.drain_trace(0).unwrap().is_empty());
    bench.session.rewind_trace().unwrap();
    assert_eq!(bench.board().requests.len(), before);
    assert_eq!(trace().supported(), None);

    bench.board().stalled = true;
    assert!(matches!(
        bench.session.drain_trace(8),
        Err(Error::Source(SourceError::Failed(_)))
    ));
    assert_eq!(trace().supported(), None);
    bench.board().stalled = false;

    // This board has no profiler. Its refusal holds for the attachment.
    for _ in 0..2 {
        assert!(matches!(
            bench.session.drain_trace(8),
            Err(Error::TraceUnsupported)
        ));
        assert_eq!(trace().supported(), Some(false));
        assert_eq!(trace().reason(), Some(ActionReason::TraceUnsupported));
    }
}

#[test]
fn a_host_with_no_elf_lists_the_typed_catalog_of_the_board() {
    let bench = Bench::new();
    let info = bench.link.info();
    assert_eq!((info.sets, info.set_handles, info.queue), (4, 32, 1024));
    assert_eq!(
        (info.entries, info.tick_us, info.max_message),
        (5, 1_000, 250)
    );
    assert_eq!(
        (info.boot_id, info.build_id),
        (0xb007_0000_0000_0001, [0; 20])
    );
    assert_eq!((info.tick, info.time_us), (250, 250_000));

    let listed: Vec<_> = bench.session.discovery().collect();
    let names: Vec<_> = listed.iter().map(|(c, _)| c.id.as_str()).collect();
    assert_eq!(
        names,
        [
            "motor.speed",
            "loop.ticks",
            "motor.saturated",
            "motor.kp",
            "motor.sign"
        ]
    );
    let scalar = |ty, unit: Option<&str>| {
        let descriptor = Descriptor::scalar(ty);
        match unit {
            Some(unit) => descriptor.with_unit(unit.parse().unwrap()),
            None => descriptor,
        }
    };
    let both = |descriptor: Descriptor| {
        vec![
            Signature::Read(descriptor.clone()),
            Signature::Subscribe(descriptor),
        ]
    };
    let expected = [
        (
            vec![Role::Signal],
            both(scalar(ScalarType::F32, Some("rad/s"))),
        ),
        (vec![Role::Signal], both(scalar(ScalarType::U32, None))),
        // The mirror binds read only, whatever the exposure lists.
        (
            vec![Role::Signal],
            vec![Signature::Read(scalar(ScalarType::Bool, None))],
        ),
        (
            vec![Role::Signal, Role::Parameter],
            both(scalar(ScalarType::F32, Some("A/(rad/s)"))),
        ),
        // The exposure lists read only, whatever the slot binds.
        (
            vec![Role::Signal, Role::Parameter],
            vec![Signature::Read(scalar(ScalarType::F32, None))],
        ),
    ];
    for ((capability, bindings), (roles, operations)) in listed.iter().zip(expected) {
        assert_eq!(
            (&capability.roles, &capability.operations),
            (&roles, &operations)
        );
        assert_eq!(bindings.len(), operations.len(), "{}", capability.id);
        for binding in *bindings {
            assert_eq!(
                (binding.id.as_str(), binding.source),
                ("runtime", Source::Runtime)
            );
            let spec = binding
                .subscription
                .map(|s| (s.acquisition, s.clock, s.max_rate_hz));
            let stream = (Acquisition::Stream, ClockSource::Target, 1_000);
            assert_eq!(
                spec,
                (binding.operation == Operation::Subscribe).then_some(stream)
            );
        }
    }
    let limits: Vec<_> = bench
        .link
        .entries()
        .iter()
        .map(|entry| entry.limits)
        .collect();
    let (range, either) = (Limits::F32(0.0, 2.0), Limits::F32Either(-1.0, 1.0));
    assert_eq!(limits, [None, None, None, Some(range), Some(either)]);
    assert_eq!(
        bench.session.read(&id("motor.hidden")).unwrap_err(),
        Error::UnknownCapability(id("motor.hidden"))
    );
}

#[test]
fn a_read_carries_the_target_time_of_its_reply() {
    let bench = Bench::new();
    SATURATED.publish(true);
    for (name, value) in [
        ("motor.kp", Value::F32(0.5)),
        ("motor.sign", Value::F32(-1.0)),
        ("motor.saturated", Value::Bool(true)),
        ("loop.ticks", Value::U32(250)),
        ("motor.speed", Value::F32(62.5)),
    ] {
        let reading = bench.session.read(&id(name)).unwrap();
        assert_eq!(reading.value, value, "{name}");
        assert_eq!(
            (reading.source, reading.clock),
            (Source::Runtime, ClockSource::Target)
        );
        assert_eq!(reading.time_us, 250_000);
    }
    bench.alone(40);
    let reading = bench.session.read(&id("loop.ticks")).unwrap();
    assert_eq!((reading.time_us, reading.value), (290_000, Value::U32(290)));
    SATURATED.publish(false);
}

#[test]
fn operations_outside_the_exposure_and_odd_rates_are_refused() {
    let bench = Bench::new();
    for name in ["motor.sign", "motor.saturated"] {
        assert_eq!(
            bench.session.watch(&id(name), 100).unwrap_err(),
            Error::UnsupportedOperation(id(name), Operation::Subscribe)
        );
    }
    // The device samples in whole ticks of 1 ms.
    for rate in [3, 300, 999] {
        assert_eq!(
            bench.session.watch(&id("motor.speed"), rate).unwrap_err(),
            Error::InvalidRate(rate)
        );
    }
    assert_eq!(
        bench.count(wire::SUBSCRIBE),
        0,
        "a refused watch reached the device"
    );
    let mut tap = bench.tap("motor.speed", 1_000);
    bench.run(10, &mut [&mut tap]).unwrap();
    assert!(tap.samples().len() >= 9);
}

#[test]
fn a_watch_streams_target_times_and_sequences() {
    let bench = Bench::new();
    let mut tap = bench.tap("loop.ticks", 100);
    assert_eq!(tap.watch.clock_source(), ClockSource::Target);
    assert_eq!(
        (tap.watch.source(), tap.watch.acquisition()),
        (Source::Runtime, Acquisition::Stream)
    );
    bench.run(95, &mut [&mut tap]).unwrap();
    let samples = tap.samples();
    assert_eq!(samples.len(), 10);
    let first = samples[0].1;
    for (n, (sequence, time_us, _)) in samples.iter().enumerate() {
        assert_eq!((*sequence, *time_us), (n as u64, first + 10_000 * n as u64));
    }
    tap.assert_ticks_match_times();
    assert_eq!(tap.gaps(), []);
}

#[test]
fn two_watches_on_one_signal_share_one_device_set() {
    let bench = Bench::new();
    let mut first = bench.tap("loop.ticks", 100);
    let other = bench.link.open().unwrap();
    let mut second = Tap {
        watch: other.watch(&id("loop.ticks"), 100).unwrap(),
        events: Vec::new(),
        error: None,
    };
    bench.run(50, &mut [&mut first, &mut second]).unwrap();
    assert_eq!(first.events, second.events);
    assert_eq!(first.samples().len(), 5);
    assert_eq!(bench.count(wire::SUBSCRIBE), 1);

    // Dropping one reader leaves the other running, with no gap.
    drop(first);
    bench.run(1_200, &mut [&mut second]).unwrap();
    assert_eq!(second.samples().len(), 125);
    assert_eq!(second.gaps(), []);
    second.assert_contiguous();
    second.assert_ticks_match_times();
    assert_eq!(
        (bench.count(wire::SUBSCRIBE), bench.count(wire::UNSUBSCRIBE)),
        (1, 0)
    );
    assert_eq!(bench.link.diagnostics().device_dropped, [(1, 0)]);

    // The last reader frees the set.
    drop(second);
    bench.run(1_200, &mut []).unwrap();
    assert_eq!(bench.count(wire::UNSUBSCRIBE), 1);
    assert_eq!(bench.link.diagnostics().device_dropped, []);
}

#[test]
fn adding_a_signal_to_a_running_set_keeps_the_first_watch_in_phase() {
    let bench = Bench::new();
    let mut ticks = bench.tap("loop.ticks", 100);
    bench.run(55, &mut [&mut ticks]).unwrap();
    let mut speed = bench.tap("motor.speed", 100);
    bench.run(100, &mut [&mut ticks, &mut speed]).unwrap();
    // Both ride in one set: a second subscribe replaced the first.
    assert_eq!(bench.count(wire::SUBSCRIBE), 2);
    assert_eq!(
        bench.link.diagnostics().device_dropped.len(),
        0,
        "no ping yet"
    );

    let times = |tap: &Tap| tap.samples().iter().map(|s| s.1).collect::<Vec<_>>();
    let original = times(&ticks);
    assert_eq!(original.len(), 16);
    assert!(original.windows(2).all(|pair| pair[1] - pair[0] == 10_000));
    assert_eq!(ticks.gaps(), []);
    ticks.assert_contiguous();
    ticks.assert_ticks_match_times();

    // The new watch starts at zero on the same grid, from the same ticks.
    let joined = speed.samples();
    assert_eq!(joined[0].0, 0);
    assert_eq!(times(&speed), original[original.len() - joined.len()..]);
    for (_, time_us, value) in joined {
        assert_eq!(*value, Value::F32((time_us / 1_000) as f32 * 0.25));
    }

    // Removing it again leaves the first watch untouched.
    drop(speed);
    bench.run(100, &mut [&mut ticks]).unwrap();
    assert_eq!(bench.count(wire::SUBSCRIBE), 3);
    let original = times(&ticks);
    assert_eq!(original.len(), 26);
    assert!(original.windows(2).all(|pair| pair[1] - pair[0] == 10_000));
    assert_eq!(ticks.gaps(), []);
}

#[test]
fn watches_at_other_rates_use_other_sets() {
    let bench = Bench::new();
    let mut fast = bench.tap("loop.ticks", 1_000);
    let mut slow = bench.tap("loop.ticks", 50);
    let mut gain = bench.tap("motor.kp", 50);
    bench
        .run(100, &mut [&mut fast, &mut slow, &mut gain])
        .unwrap();
    // Each set has its own period, and setting up a set takes a tick.
    for (tap, period_us, least) in [(&fast, 1_000, 100), (&slow, 20_000, 5), (&gain, 20_000, 5)] {
        let times: Vec<_> = tap.samples().iter().map(|s| s.1).collect();
        assert!(
            times.len() >= least && times.len() <= least + 3,
            "{}",
            times.len()
        );
        assert!(times.windows(2).all(|pair| pair[1] - pair[0] == period_us));
        assert_eq!(tap.gaps(), []);
        tap.assert_contiguous();
    }
    assert!(gain.samples().iter().all(|s| *s.2 == Value::F32(0.5)));
    // The two 50 Hz watches share a set, so they share its ticks.
    let shared = slow.samples().len() - gain.samples().len();
    assert!(
        slow.samples()[shared..]
            .iter()
            .map(|s| s.1)
            .eq(gain.samples().iter().map(|s| s.1))
    );
    assert_eq!(bench.count(wire::SUBSCRIBE), 3);
    // Every rate has its own set. A fifth rate finds none free.
    let _third = bench.tap("loop.ticks", 500);
    let _fourth = bench.tap("loop.ticks", 250);
    let refused = bench.session.watch(&id("loop.ticks"), 200).unwrap_err();
    assert_eq!(
        refused,
        Error::Source(SourceError::Failed("the device is busy".into()))
    );
    bench
        .run(20, &mut [&mut fast, &mut slow, &mut gain])
        .unwrap();
    assert!(fast.error.is_none() && slow.error.is_none());
}

#[test]
fn a_stalled_reader_costs_one_counted_gap() {
    let bench = Bench::new();
    let mut tap = bench.tap("loop.ticks", 1_000);
    bench.run(20, &mut [&mut tap]).unwrap();
    // The host takes nothing for 200 ms. The tick keeps returning and the
    // ring keeps its oldest records.
    bench.board().stalled = true;
    bench.alone(200);
    bench.board().stalled = false;
    bench.run(1_500, &mut [&mut tap]).unwrap();

    let gaps = tap.gaps();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    let (sequence, count, time_us) = gaps[0];
    assert!(count > 100, "{count}");
    tap.assert_contiguous();
    tap.assert_ticks_match_times();
    // The gap carries the time of the first sample received after the loss.
    let after = tap
        .samples()
        .into_iter()
        .find(|s| s.0 == sequence + count)
        .unwrap();
    assert_eq!(time_us, after.1);
    // In this isolated test the device counted exactly what the host missed.
    assert_eq!(bench.link.diagnostics().device_dropped, [(1, count as u32)]);
    assert_eq!(tap.samples().len() as u64 + count, 20 + 200 + 1_500);
}

#[test]
fn lost_duplicated_and_cut_frames_become_exact_gaps() {
    let bench = Bench::new();
    let mut seen = 0;
    bench.board().fate = Box::new(move |message| {
        if message[0] != wire::SAMPLE {
            return Fate::Pass;
        }
        seen += 1;
        match seen {
            3 => Fate::Drop,
            5 => Fate::Twice,
            8 => Fate::Cut,
            _ => Fate::Pass,
        }
    });
    let mut tap = bench.tap("loop.ticks", 100);
    bench.run(1_300, &mut [&mut tap]).unwrap();

    let samples = tap.samples();
    let first = samples[0].1;
    // The third frame is lost. The cut eighth also takes the ninth with it.
    assert_eq!(tap.gaps(), [(2, 1, first + 30_000), (7, 2, first + 90_000)]);
    // A lost frame has no observed time, so each gap carries the time of
    // the sample that follows it.
    for (sequence, count, time_us) in tap.gaps() {
        let after = samples.iter().find(|s| s.0 == sequence + count).unwrap();
        assert_eq!(after.1, time_us);
    }
    assert_eq!(samples.len(), 130 - 3);
    tap.assert_contiguous();
    tap.assert_ticks_match_times();
    let diagnostics = bench.link.diagnostics();
    assert_eq!((diagnostics.bad_frames, diagnostics.stale_messages), (1, 1));
    // A ping overtook queued samples and moved no watch.
    assert_eq!(diagnostics.device_dropped, [(1, 0)]);
    assert!(bench.count(wire::PING) >= 1);
}

#[test]
fn rapid_set_changes_never_disturb_a_running_watch() {
    let bench = Bench::new();
    let mut ticks = bench.tap("loop.ticks", 100);
    for round in 0..20 {
        let name = ["motor.speed", "motor.kp"][round % 2];
        let mut other = bench.tap(name, 100);
        bench.run(27, &mut [&mut ticks, &mut other]).unwrap();
        assert_eq!(other.gaps(), []);
        assert!(other.samples().len() >= 2, "round {round}");
        drop(other);
        bench.run(3, &mut [&mut ticks]).unwrap();
    }
    assert_eq!(bench.count(wire::SUBSCRIBE), 41);
    let times: Vec<_> = ticks.samples().iter().map(|s| s.1).collect();
    assert!(times.len() >= 60, "{}", times.len());
    assert!(times.windows(2).all(|pair| pair[1] - pair[0] == 10_000));
    assert_eq!(ticks.gaps(), []);
    ticks.assert_contiguous();
    ticks.assert_ticks_match_times();
}

#[test]
fn a_host_that_stops_renewing_loses_the_lease_and_can_attach_again() {
    let bench = Bench::new();
    let mut tap = bench.tap("loop.ticks", 100);
    bench.run(50, &mut [&mut tap]).unwrap();
    let before = tap.samples().len();

    // A second host on the same cable has to wait for the lease.
    let busy = link::attach(Cable(Arc::clone(&bench.board)), target()).err();
    assert_eq!(busy, Some(LinkError::Refused(wire::status::BUSY)));

    // The host stalls for 3.5 s with the device unable to transmit.
    bench.board().stalled = true;
    bench.alone(3_500);
    bench.board().stalled = false;
    assert_eq!(bench.run(50, &mut [&mut tap]), Err(LinkError::LeaseLost));
    // Nothing queued under the old lease arrives after it.
    assert_eq!(tap.samples().len(), before);
    assert_eq!(
        tap.error,
        Some(Error::Source(SourceError::Failed(
            LinkError::LeaseLost.to_string()
        )))
    );
    assert_eq!(bench.run(10, &mut []), Err(LinkError::Closed));
    assert_eq!(
        bench.session.read(&id("motor.kp")).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );

    // A fresh hello gets a new session with its own sequence.
    let fresh = link::attach(Cable(Arc::clone(&bench.board)), target()).unwrap();
    let session = fresh.open().unwrap();
    let mut tap = Tap {
        watch: session.watch(&id("loop.ticks"), 100).unwrap(),
        events: Vec::new(),
        error: None,
    };
    let attached = fresh.info().time_us;
    for _ in 0..10 {
        fresh.service(TICK * 5).unwrap();
        tap.drain();
    }
    let samples = tap.samples();
    assert_eq!(samples[0].0, 0);
    assert!(samples.iter().all(|s| s.1 > attached));
    tap.assert_ticks_match_times();
}

#[test]
fn a_board_reset_ends_every_watch_once_and_a_new_session_starts_clean() {
    let bench = Bench::new();
    let mut ticks = bench.tap("loop.ticks", 100);
    let mut speed = bench.tap("motor.speed", 1_000);
    bench.run(120, &mut [&mut ticks, &mut speed]).unwrap();
    let seen = (ticks.samples().len(), speed.samples().len());

    bench.board().reset(0xb007_0000_0000_0002);
    // The next renewal finds a device with no lease.
    assert_eq!(
        bench.run(2_000, &mut [&mut ticks, &mut speed]),
        Err(LinkError::NoSession)
    );
    let ended = Error::Source(SourceError::Failed(LinkError::NoSession.to_string()));
    for (tap, seen) in [(&mut ticks, seen.0), (&mut speed, seen.1)] {
        assert_eq!(tap.error.as_ref(), Some(&ended));
        // The board sent nothing after its reset.
        assert!(tap.samples().len() <= seen + 1);
        // The error is terminal and arrives once.
        assert_eq!(tap.watch.poll(), Ok(None));
    }
    assert_eq!(
        bench.link.open().unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );

    let fresh = link::attach(Cable(Arc::clone(&bench.board)), target()).unwrap();
    assert_eq!(fresh.info().boot_id, 0xb007_0000_0000_0002);
    let session = fresh.open().unwrap();
    let mut tap = Tap {
        watch: session.watch(&id("loop.ticks"), 100).unwrap(),
        events: Vec::new(),
        error: None,
    };
    for _ in 0..10 {
        fresh.service(TICK * 5).unwrap();
        tap.drain();
    }
    // Only the new boot's samples, counted from zero on its new clock.
    let samples = tap.samples();
    assert_eq!(samples[0].0, 0);
    assert!(samples.iter().all(|s| s.1 < 5_000_000));
    tap.assert_contiguous();
    tap.assert_ticks_match_times();
}

#[test]
fn an_oversize_request_never_reaches_the_device_or_closes_the_link() {
    let bench = Bench::new();
    bench.alone(3500);
    let mut client = wait(link::Client::attach(Cable(Arc::clone(&bench.board)), 123)).unwrap();
    let handle = client.entries().iter().position(|e| e.read).unwrap() as u16;
    let error = wait(client.read(&[handle; 255])).unwrap_err();
    assert_eq!(error, LinkError::Refused(wire::status::TOO_LARGE));
    assert!(!error.is_fatal());
    assert_eq!(bench.count(wire::READ), 0);
    assert!(wait(client.read(&[handle])).is_ok());
}

#[test]
fn losing_a_subscription_reply_disconnects_the_session() {
    let bench = Bench::new();
    bench.board().fate = Box::new(|message| {
        if message[0] == (wire::SUBSCRIBE | wire::REPLY) {
            Fate::Drop
        } else {
            Fate::Pass
        }
    });
    assert_eq!(
        bench.session.watch(&id("loop.ticks"), 100).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
    assert_eq!(bench.count(wire::SUBSCRIBE), 1);
    assert_eq!(bench.link.service(TICK), Err(LinkError::Closed));
}

#[test]
fn an_unplugged_cable_ends_the_session() {
    let bench = Bench::new();
    let mut tap = bench.tap("loop.ticks", 100);
    bench.run(30, &mut [&mut tap]).unwrap();
    bench.board().unplugged = true;
    let error = bench.run(30, &mut [&mut tap]).unwrap_err();
    assert_eq!(error, LinkError::Io("unplugged".into()));
    assert!(error.is_fatal());
    assert!(tap.error.is_some());
    assert_eq!(
        bench.session.watch(&id("loop.ticks"), 100).unwrap_err(),
        Error::Source(SourceError::Disconnected)
    );
}

#[test]
fn one_task_reads_and_watches_without_a_second_thread() {
    let (_serial, board) = plugged();
    let cable = Cable(Arc::clone(&board));
    let mut link = wait(Driven::attach(cable, 7, target())).unwrap();
    assert!(link.session().capabilities().count() > 1);

    let names = ["loop.ticks", "motor.kp", "loop.ticks"].map(id);
    let readings = wait(link.read(&names)).unwrap();
    assert_eq!(readings.len(), 3);
    assert_eq!(readings[0].value, readings[2].value);
    assert!(readings.iter().all(|r| r.time_us == readings[0].time_us));
    assert_eq!(readings[0].clock, ClockSource::Target);
    // A value answers one request only.
    assert!(link.session().read(&id("motor.kp")).is_err());
    assert!(wait(link.read(&[id("motor.hidden")])).is_err());

    let mut tap = Tap {
        watch: link.session().watch(&id("loop.ticks"), 100).unwrap(),
        events: Vec::new(),
        error: None,
    };
    let turn = |link: &mut Driven<Cable>| wait(link.service(TICK * 5));
    let end = board.lock().unwrap().host + TICK * 100;
    while board.lock().unwrap().host < end {
        turn(&mut link).unwrap();
        tap.drain();
    }
    assert!(tap.samples().len() >= 9);
    tap.assert_contiguous();
    tap.assert_ticks_match_times();

    let count = |kind| {
        let board = board.lock().unwrap();
        board.requests.iter().filter(|&&k| k == kind).count()
    };
    assert_eq!(count(wire::UNSUBSCRIBE), 0);
    drop(tap);
    turn(&mut link).unwrap();
    assert_eq!(count(wire::UNSUBSCRIBE), 1);

    // This board has no profiler.
    assert_eq!(
        wait(link.drain_trace(8)).unwrap_err(),
        Error::TraceUnsupported
    );
}

#[test]
fn a_task_driven_link_ends_its_watches_with_the_cable() {
    let (_serial, board) = plugged();
    let cable = Cable(Arc::clone(&board));
    let mut link = wait(Driven::attach(cable, 7, target())).unwrap();
    let mut tap = Tap {
        watch: link.session().watch(&id("loop.ticks"), 100).unwrap(),
        events: Vec::new(),
        error: None,
    };
    wait(link.service(TICK * 30)).unwrap();
    board.lock().unwrap().unplugged = true;
    let error = wait(link.service(TICK * 30)).unwrap_err();
    assert_eq!(error, LinkError::Io("unplugged".into()));
    tap.drain();
    assert!(tap.error.is_some());
    assert!(link.session().watch(&id("loop.ticks"), 100).is_err());
}

/// Polls until `done`, for a worker that finishes on its own thread.
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting until {what}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_runtime_worker_serves_the_link_for_every_client_and_closes_it() {
    use verlet_core::{Receive, Runtime, RuntimeError};

    let (_serial, board) = plugged();
    let runtime = Runtime::new();
    let cable = Arc::clone(&board);
    let opens = Arc::new(Mutex::new(0));
    let opened = Arc::clone(&opens);
    let sid = runtime
        .attach_link(target(), move || {
            *opened.lock().unwrap() += 1;
            Ok(Cable(Arc::clone(&cable)))
        })
        .unwrap();
    assert_eq!(*opens.lock().unwrap(), 1);

    // The worker services the link. No client calls it.
    let session = runtime.client().open(sid).unwrap();
    assert_eq!(session.id(), Some(sid));
    assert_eq!(session.target(), &target());
    let other = runtime.client().open(sid).unwrap();
    let mut first = session.watch(&id("loop.ticks"), 100).unwrap();
    let mut second = other.watch(&id("loop.ticks"), 100).unwrap();
    let wait = Duration::from_secs(10);
    for watch in [&mut first, &mut second] {
        // The simulated cable advances without sleeping. A descheduled reader
        // may lose a whole buffer, but the worker must account for each slot.
        let deadline = std::time::Instant::now() + wait;
        let mut samples = 0;
        let mut next = None;
        while samples < 5 {
            let left = deadline
                .checked_duration_since(std::time::Instant::now())
                .unwrap();
            let (sequence, count) = match watch.recv_timeout(left).unwrap() {
                Receive::Event(WatchEvent::Sample(sample)) => {
                    assert_eq!(sample.value, Value::U32((sample.time_us / 1_000) as u32));
                    samples += 1;
                    (sample.sequence, 1)
                }
                Receive::Event(WatchEvent::Gap {
                    reason: verlet_core::GapReason::BufferOverrun,
                    sequence,
                    count,
                    ..
                }) if count > 0 => (sequence, count),
                other => panic!("expected a sample or reader overrun, got {other:?}"),
            };
            if let Some(expected) = next {
                assert_eq!(sequence, expected);
            }
            next = Some(sequence + count);
        }
    }
    // A read takes its turn between two service calls of the worker.
    for _ in 0..50 {
        let reading = other.read(&id("loop.ticks")).unwrap();
        assert_eq!(reading.clock, ClockSource::Target);
    }
    // The worker keeps the lease well past its three seconds.
    eventually("the board has run for four seconds", || {
        board.lock().unwrap().host >= Duration::from_secs(4)
    });
    assert_eq!(
        session.link_status().unwrap().info.boot_id,
        0xb007_0000_0000_0001
    );
    assert!(
        session
            .link_status()
            .unwrap()
            .diagnostics
            .device_time_us
            .is_some()
    );
    session.read(&id("motor.speed")).unwrap();

    // Detaching ends the device's streams and retires the session.
    let subscribed = board.lock().unwrap().requests.len();
    runtime.detach(sid).unwrap();
    eventually("the worker retires the session", || {
        runtime.client().sessions().unwrap().is_empty()
    });
    let after = board.lock().unwrap().requests[subscribed..].to_vec();
    assert!(after.contains(&wire::UNSUBSCRIBE), "{after:?}");
    for watch in [&mut first, &mut second] {
        // What the watch had buffered comes first, then its one error.
        let error = loop {
            match watch.recv_timeout(wait) {
                Ok(Receive::Event(_)) => {}
                Ok(other) => panic!("expected the watch to end, got {other:?}"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.code(), "disconnected");
    }

    // The board still holds that lease. A new attachment opens the pipe
    // again until the lease has run out. Board time only passes while a
    // host waits on the cable, so each attempt stands for half a second.
    let cable = Arc::clone(&board);
    let opened = Arc::clone(&opens);
    let next = runtime
        .attach_link(target(), move || {
            *opened.lock().unwrap() += 1;
            let mut board = cable.lock().unwrap();
            (0..500).for_each(|_| board.step());
            Ok(Cable(Arc::clone(&cable)))
        })
        .unwrap();
    assert!(*opens.lock().unwrap() > 2);
    assert_ne!(next, sid);

    // A lost pipe retires the session and fails later attachments.
    board.lock().unwrap().unplugged = true;
    eventually("the worker retires the session", || {
        runtime.client().sessions().unwrap().is_empty()
    });
    let cable = Arc::clone(&board);
    let failed = runtime.attach_link(target(), move || Ok(Cable(Arc::clone(&cable))));
    assert_eq!(failed.as_ref().unwrap_err().code(), "link_io");
    let refused = runtime.attach_link(target(), || -> Result<Cable, _> {
        Err(RuntimeError::Target(Error::ProbeBusy))
    });
    assert_eq!(refused.unwrap_err().code(), "probe_busy");
    assert!(runtime.client().sessions().unwrap().is_empty());
}
