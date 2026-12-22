//! Drives `serve` against a real firmware runtime through scripted byte
//! pipes and the mock time driver. No executor and no hardware.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};

use embassy_time::{Duration, MockDriver};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use verlet_embassy::{Notify, now_us, serve};
use verlet_firmware::runtime::frame::{self, Decoder, MAX_FRAME};
use verlet_firmware::runtime::wire::{self, status};
use verlet_firmware::runtime::{Config, FramedPort, Runtime, Sampler};

verlet_firmware::capabilities! {
    "embassy.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
}

verlet_firmware::expose! {
    static CATALOG;
    "embassy.ticks": [read, subscribe];
}

const LEASE: u32 = 0x1234_5678;
const OTHER: u32 = 0x0bad_cafe;
/// `kind, lease, tag`, then the status.
const STATUS: usize = 9;
const BODY: usize = 10;
const UNLIMITED: usize = usize::MAX;

static NOTIFY: Notify = Notify::new();

fn wake() {
    NOTIFY.signal();
}

/// The mirror, the notification and the mock clock are statics, so one test
/// runs at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Debug)]
struct Fault(ErrorKind);

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl std::error::Error for Fault {}

impl embedded_io_async::Error for Fault {
    fn kind(&self) -> ErrorKind {
        self.0
    }
}

enum Input {
    Bytes(Vec<u8>),
    Fail(ErrorKind),
    End,
}

/// What the receiver returns, one script entry at a time.
struct RxState {
    script: VecDeque<Input>,
    /// Most bytes one read returns.
    limit: usize,
    /// Every read fails with this.
    always: Option<ErrorKind>,
    /// Reads that returned.
    reads: usize,
    waker: Option<Waker>,
}

struct Rx(Rc<RefCell<RxState>>);

impl ErrorType for Rx {
    type Error = Fault;
}

impl Read for Rx {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Fault> {
        poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            let result = if let Some(kind) = state.always {
                Err(Fault(kind))
            } else {
                let limit = state.limit;
                match state.script.front_mut() {
                    None => {
                        state.waker = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                    Some(Input::Bytes(bytes)) => {
                        let count = bytes.len().min(buf.len()).min(limit);
                        buf[..count].copy_from_slice(&bytes[..count]);
                        bytes.drain(..count);
                        if bytes.is_empty() {
                            state.script.pop_front();
                        }
                        Ok(count)
                    }
                    Some(Input::Fail(kind)) => {
                        let kind = *kind;
                        state.script.pop_front();
                        Err(Fault(kind))
                    }
                    Some(Input::End) => {
                        state.script.pop_front();
                        Ok(0)
                    }
                }
            };
            state.reads += 1;
            Poll::Ready(result)
        })
        .await
    }
}

/// What the transmitter accepts.
struct TxState {
    written: Vec<u8>,
    /// Bytes it still takes. At zero a write waits.
    budget: usize,
    /// Most bytes one write takes.
    limit: usize,
    /// At a budget of zero, the next write fails with this instead.
    fail: Option<ErrorKind>,
    waker: Option<Waker>,
}

struct Tx(Rc<RefCell<TxState>>);

impl ErrorType for Tx {
    type Error = Fault;
}

impl Write for Tx {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Fault> {
        poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            if state.budget == 0 {
                if let Some(kind) = state.fail.take() {
                    return Poll::Ready(Err(Fault(kind)));
                }
                state.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let count = buf.len().min(state.limit).min(state.budget);
            if state.budget != UNLIMITED {
                state.budget -= count;
            }
            state.written.extend(&buf[..count]);
            Poll::Ready(Ok(count))
        })
        .await
    }

    async fn flush(&mut self) -> Result<(), Fault> {
        Ok(())
    }
}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug, PartialEq)]
struct Sample {
    lease: u32,
    stream: u16,
    sequence: u32,
    time_us: u64,
    value: u32,
}

/// The host end of the pipes, the control tick and the task's waker.
struct Host {
    sampler: Sampler<'static>,
    rx: Rc<RefCell<RxState>>,
    tx: Rc<RefCell<TxState>>,
    decoder: Decoder,
    /// Bytes of `tx.written` already decoded.
    decoded: usize,
    messages: Vec<Vec<u8>>,
    bad_frames: usize,
    lease: u32,
    tag: u32,
    woken: Arc<Flag>,
    _serial: MutexGuard<'static, ()>,
}

fn setup<const SETS: usize, const QUEUE: usize>() -> (FramedPort<'static>, Rx, Tx, Host) {
    let serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    MockDriver::get().reset();
    MockDriver::get().advance(Duration::from_secs(1));
    let runtime = Box::leak(Box::new(Runtime::<SETS, QUEUE>::new(
        &CATALOG,
        Config {
            tick_us: 1_000,
            wake: Some(wake),
            ..Config::DEFAULT
        },
    )));
    let (sampler, port) = runtime.split();
    let rx = Rc::new(RefCell::new(RxState {
        script: VecDeque::new(),
        limit: UNLIMITED,
        always: None,
        reads: 0,
        waker: None,
    }));
    let tx = Rc::new(RefCell::new(TxState {
        written: Vec::new(),
        budget: UNLIMITED,
        limit: UNLIMITED,
        fail: None,
        waker: None,
    }));
    let host = Host {
        sampler,
        rx: rx.clone(),
        tx: tx.clone(),
        decoder: Decoder::new(),
        decoded: 0,
        messages: Vec::new(),
        bad_frames: 0,
        lease: LEASE,
        tag: 0,
        woken: Arc::new(Flag(AtomicBool::new(false))),
        _serial: serial,
    };
    (FramedPort::new(port), Rx(rx), Tx(tx), host)
}

fn encode(message: &[u8]) -> Vec<u8> {
    let mut out = [0; MAX_FRAME];
    let len = frame::encode(message, false, &mut out).unwrap();
    out[..len].to_vec()
}

fn u16_at(message: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(message[at..at + 2].try_into().unwrap())
}

fn u32_at(message: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(message[at..at + 4].try_into().unwrap())
}

impl Host {
    /// Polls the task until it waits on something nobody has woken.
    fn run<F: Future>(&mut self, mut task: Pin<&mut F>) {
        let waker = Waker::from(self.woken.clone());
        let mut context = Context::from_waker(&waker);
        for _ in 0..1_000 {
            self.woken.0.store(false, Ordering::SeqCst);
            assert!(task.as_mut().poll(&mut context).is_pending());
            if !self.woken.0.load(Ordering::SeqCst) {
                return;
            }
        }
        panic!("the task never went idle");
    }

    fn advance(&mut self, micros: u64) {
        MockDriver::get().advance(Duration::from_micros(micros));
    }

    /// One control tick, one millisecond later.
    fn tick(&mut self) {
        self.advance(1_000);
        self.sampler.sample(now_us());
    }

    fn feed(&mut self, input: Input) {
        let mut rx = self.rx.borrow_mut();
        rx.script.push_back(input);
        if let Some(waker) = rx.waker.take() {
            waker.wake();
        }
    }

    /// Lets the transmitter take `budget` more bytes.
    fn allow(&mut self, budget: usize) {
        let mut tx = self.tx.borrow_mut();
        tx.budget = budget;
        if let Some(waker) = tx.waker.take() {
            waker.wake();
        }
    }

    fn request(&mut self, kind: u8, body: &[u8]) -> Vec<u8> {
        self.tag += 1;
        let mut message = vec![kind];
        message.extend(self.lease.to_le_bytes());
        message.extend(self.tag.to_le_bytes());
        message.extend(body);
        encode(&message)
    }

    /// Queues one framed request and returns its tag.
    fn send(&mut self, kind: u8, body: &[u8]) -> u32 {
        let frame = self.request(kind, body);
        self.feed(Input::Bytes(frame));
        self.tag
    }

    fn written(&self) -> usize {
        self.tx.borrow().written.len()
    }

    /// Decodes what the transmitter has taken since the last call.
    fn collect(&mut self) {
        let tx = self.tx.borrow();
        for &byte in &tx.written[self.decoded..] {
            match self.decoder.push(byte) {
                Some(Ok(message)) => self.messages.push(message.to_vec()),
                Some(Err(_)) => self.bad_frames += 1,
                None => {}
            }
        }
        self.decoded = tx.written.len();
    }

    /// Removes and returns the oldest reply.
    fn reply(&mut self) -> Option<Vec<u8>> {
        self.collect();
        let at = self
            .messages
            .iter()
            .position(|message| message[0] != wire::SAMPLE)?;
        Some(self.messages.remove(at))
    }

    /// Removes and returns every sample received so far.
    fn samples(&mut self) -> Vec<Sample> {
        self.collect();
        let (samples, rest) = std::mem::take(&mut self.messages)
            .into_iter()
            .partition(|message| message[0] == wire::SAMPLE);
        self.messages = rest;
        samples
            .iter()
            .map(|message: &Vec<u8>| {
                assert_eq!(message.len(), wire::SAMPLE_HEADER + 4);
                Sample {
                    lease: u32_at(message, 1),
                    stream: u16_at(message, 5),
                    sequence: u32_at(message, 7),
                    time_us: u64::from_le_bytes(message[11..19].try_into().unwrap()),
                    value: u32_at(message, 19),
                }
            })
            .collect()
    }

    /// Sends a request and runs the task and the control tick until its
    /// reply arrives.
    fn exchange<F: Future>(&mut self, mut task: Pin<&mut F>, kind: u8, body: &[u8]) -> Vec<u8> {
        let tag = self.send(kind, body);
        for _ in 0..4 {
            self.run(task.as_mut());
            if let Some(reply) = self.reply() {
                assert_eq!(reply[0], kind | wire::REPLY);
                assert_eq!(u32_at(&reply, 5), tag);
                return reply;
            }
            self.tick();
        }
        panic!("no reply to request {tag}");
    }

    /// Attaches with `lease` and returns the status.
    fn hello<F: Future>(&mut self, task: Pin<&mut F>, lease: u32) -> u8 {
        self.lease = lease;
        self.exchange(task, wire::HELLO, &[wire::VERSION])[STATUS]
    }

    /// Subscribes to the tick counter on every control tick. Returns the stream.
    fn subscribe<F: Future>(&mut self, task: Pin<&mut F>) -> u16 {
        let reply = self.exchange(task, wire::SUBSCRIBE, &[0, 1, 0, 1, 0, 0]);
        assert_eq!(reply[STATUS], status::DONE);
        u16_at(&reply, BODY)
    }

    /// Returns the fault count and the drop count of the one stream.
    fn ping<F: Future>(&mut self, task: Pin<&mut F>) -> (u16, u32) {
        let reply = self.exchange(task, wire::PING, &[]);
        assert_eq!(reply[STATUS], status::DONE);
        ping_counts(&reply)
    }
}

/// `time u64, rx_errors u16, sets u8`, then `stream u16, dropped u32` each.
fn ping_counts(reply: &[u8]) -> (u16, u32) {
    let dropped = match reply[BODY + 10] {
        0 => 0,
        _ => u32_at(reply, BODY + 13),
    };
    (u16_at(reply, BODY + 8), dropped)
}

#[test]
fn a_request_split_into_single_bytes_gets_one_whole_reply() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    host.rx.borrow_mut().limit = 1;

    let reply = host.exchange(task.as_mut(), wire::HELLO, &[wire::VERSION]);

    assert_eq!(reply[STATUS], status::DONE);
    assert_eq!(reply.len(), wire::REPLY_HEADER + wire::INFO_LEN);
    assert_eq!(u32_at(&reply, 1), LEASE);
    // Fourteen bytes of request, one per read.
    assert_eq!(host.rx.borrow().reads, 14);
    // A new task starts its output with a delimiter.
    assert_eq!(host.tx.borrow().written[0], 0);
    assert_eq!(host.bad_frames, 0);
}

#[test]
fn partial_writes_deliver_every_frame_whole_and_in_order() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    host.tx.borrow_mut().limit = 3;

    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    let stream = host.subscribe(task.as_mut());
    for value in 0..20 {
        TICKS.publish(value);
        host.tick();
        host.run(task.as_mut());
    }

    let samples = host.samples();
    assert!(samples.len() >= 20);
    for (sequence, sample) in samples.iter().enumerate() {
        assert_eq!((sample.lease, sample.stream), (LEASE, stream));
        assert_eq!(sample.sequence, sequence as u32);
    }
    let values: Vec<u32> = samples[samples.len() - 20..]
        .iter()
        .map(|sample| sample.value)
        .collect();
    assert_eq!(values, (0..20).collect::<Vec<u32>>());
    assert_eq!(host.bad_frames, 0);
}

#[test]
fn the_receiver_keeps_working_while_the_transmitter_is_blocked() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    host.subscribe(task.as_mut());
    host.run(task.as_mut());
    let first = host.samples().len() as u32;

    host.allow(0);
    let stalled = host.written();
    for _ in 0..5 {
        host.tick();
        host.run(task.as_mut());
    }
    // A frame that fails its check, a request, and a second request that
    // arrives while the first reply cannot leave.
    host.feed(Input::Bytes(vec![0x03, 0x11, 0x22, 0x00]));
    let answered = host.send(wire::PING, &[]);
    host.send(wire::PING, &[]);
    host.run(task.as_mut());
    assert_eq!(host.written(), stalled);

    host.allow(UNLIMITED);
    host.run(task.as_mut());

    let sequences: Vec<u32> = host.samples().iter().map(|s| s.sequence).collect();
    assert_eq!(sequences, (first..first + 5).collect::<Vec<u32>>());
    let reply = host.reply().unwrap();
    assert_eq!((reply[0], reply[STATUS]), (wire::PING | wire::REPLY, 0));
    assert_eq!(u32_at(&reply, 5), answered);
    // The receiver had counted the bad frame before it took the request.
    assert_eq!(ping_counts(&reply).0, 1);
    // The second request was skipped and counted, not answered.
    assert!(host.reply().is_none());
    assert_eq!(host.ping(task.as_mut()).0, 2);
    assert_eq!(host.bad_frames, 0);
}

#[test]
fn a_full_ring_drops_whole_records_and_the_gap_matches_the_drop_count() {
    let (mut port, mut rx, mut tx, mut host) = setup::<1, 64>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    host.subscribe(task.as_mut());
    host.run(task.as_mut());
    let mut samples = host.samples();

    host.allow(0);
    for _ in 0..100 {
        // The control tick returns whether or not anything drains.
        host.tick();
        host.run(task.as_mut());
    }
    host.allow(UNLIMITED);
    host.run(task.as_mut());
    host.tick();
    host.run(task.as_mut());
    samples.extend(host.samples());

    let last = samples.last().unwrap().sequence;
    let missing = last + 1 - samples.len() as u32;
    assert!(missing > 0);
    let jumps = samples
        .windows(2)
        .filter(|pair| pair[1].sequence != pair[0].sequence + 1)
        .count();
    assert_eq!(jumps, 1);
    assert_eq!(host.ping(task.as_mut()), (0, missing));
    assert_eq!(host.bad_frames, 0);
}

#[test]
fn a_queued_record_wakes_the_idle_task() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    host.subscribe(task.as_mut());
    host.run(task.as_mut());
    host.samples();
    assert!(!host.woken.0.load(Ordering::SeqCst));

    // The clock stands still and no byte arrives, so only the sampler's
    // wake hook can wake the task.
    TICKS.publish(7);
    host.sampler.sample(now_us());

    assert!(host.woken.0.load(Ordering::SeqCst));
    host.run(task.as_mut());
    let samples = host.samples();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].value, 7);
}

#[test]
fn the_lease_ends_while_the_transmitter_is_blocked() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    host.subscribe(task.as_mut());
    host.run(task.as_mut());
    host.samples();

    host.allow(0);
    for _ in 0..30 {
        host.tick();
        host.run(task.as_mut());
    }
    let stalled_at = now_us();
    // No renewal for more than three seconds. The control tick keeps running.
    for tick in 0..3_100 {
        host.tick();
        if tick % 50 == 0 {
            host.run(task.as_mut());
        }
    }
    host.allow(UNLIMITED);
    host.run(task.as_mut());

    // Only the bytes already handed to the driver leave. The other queued
    // records are gone.
    let late = host.samples();
    assert_eq!(late.len(), 1);
    assert!(late[0].time_us <= stalled_at);
    for _ in 0..5 {
        host.tick();
        host.run(task.as_mut());
    }
    assert!(host.samples().is_empty());

    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
    let stream = host.subscribe(task.as_mut());
    host.tick();
    host.run(task.as_mut());
    let fresh = host.samples();
    assert!(!fresh.is_empty());
    assert_eq!(
        (fresh[0].lease, fresh[0].stream, fresh[0].sequence),
        (OTHER, stream, 0)
    );
    assert_eq!(host.bad_frames, 0);
}

#[test]
fn the_lease_ends_on_the_target_clock_without_any_io() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);

    for _ in 0..29 {
        host.advance(100_000);
        host.run(task.as_mut());
    }
    // 2.9 s in, the first host still owns the link.
    assert_eq!(host.hello(task.as_mut(), OTHER), status::BUSY);

    for _ in 0..2 {
        host.advance(100_000);
        host.run(task.as_mut());
    }
    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
}

#[test]
fn a_line_fault_discards_input_up_to_the_next_delimiter() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);

    let cut = host.request(wire::PING, &[]);
    let (head, tail) = cut.split_at(cut.len() / 2);
    host.feed(Input::Bytes(head.to_vec()));
    host.feed(Input::Fail(ErrorKind::Other));
    host.feed(Input::Bytes(tail.to_vec()));
    let whole = host.send(wire::PING, &[]);
    host.run(task.as_mut());

    let reply = host.reply().unwrap();
    assert_eq!(u32_at(&reply, 5), whole);
    assert_eq!(reply[STATUS], status::DONE);
    // The delimiter after a reported line fault is only a resync point.
    assert_eq!(ping_counts(&reply).0, 1);
    assert!(host.reply().is_none());
}

#[test]
fn a_write_error_ends_the_lease_and_the_next_output_starts_with_a_delimiter() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    host.subscribe(task.as_mut());
    host.run(task.as_mut());
    host.samples();

    // The driver takes five bytes of the next sample, then fails.
    let start = host.written();
    host.allow(5);
    host.tx.borrow_mut().fail = Some(ErrorKind::Other);
    host.tick();
    host.run(task.as_mut());
    assert_eq!(host.written(), start + 5);

    host.allow(UNLIMITED);
    let reply = host.exchange(task.as_mut(), wire::PING, &[]);
    assert_eq!(reply[STATUS], status::NO_SESSION);
    assert_eq!(host.tx.borrow().written[start + 5], 0);
    // The host drops the cut frame and nothing else.
    assert_eq!(host.bad_frames, 1);
    assert!(host.samples().is_empty());
    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
}

#[test]
fn dropping_the_task_ends_the_lease_and_a_new_task_starts_clean() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let start;
    {
        let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
        assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
        host.subscribe(task.as_mut());
        host.run(task.as_mut());
        host.samples();

        // Cancel in the middle of a write.
        start = host.written();
        host.allow(4);
        host.tick();
        host.run(task.as_mut());
        assert_eq!(host.written(), start + 4);
    }

    host.allow(UNLIMITED);
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    // A live lease would answer busy.
    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
    assert_eq!(host.tx.borrow().written[start + 4], 0);
    assert_eq!(host.bad_frames, 1);
    for _ in 0..3 {
        host.tick();
        host.run(task.as_mut());
    }
    assert!(host.samples().is_empty());
}

#[test]
fn end_of_input_ends_the_lease() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);

    host.feed(Input::End);
    host.run(task.as_mut());

    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
}

#[test]
fn a_disconnect_error_ends_the_lease() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);

    host.feed(Input::Fail(ErrorKind::NotConnected));
    host.run(task.as_mut());

    assert_eq!(host.hello(task.as_mut(), OTHER), status::DONE);
}

#[test]
fn a_receiver_that_always_fails_backs_off_and_recovers() {
    let (mut port, mut rx, mut tx, mut host) = setup::<2, 1024>();
    let mut task = pin!(serve(&mut port, &mut rx, &mut tx, &NOTIFY));
    assert_eq!(host.hello(task.as_mut(), LEASE), status::DONE);
    let before = host.rx.borrow().reads;

    host.rx.borrow_mut().always = Some(ErrorKind::Other);
    // `run` returns, so the task waits instead of spinning.
    host.run(task.as_mut());
    assert_eq!(host.rx.borrow().reads, before + 4);
    for retry in 1..=3 {
        host.advance(10_000);
        host.run(task.as_mut());
        assert_eq!(host.rx.borrow().reads, before + 4 + retry);
    }

    host.rx.borrow_mut().always = None;
    host.advance(10_000);
    // The receiver discards up to the next delimiter after a fault.
    host.feed(Input::Bytes(vec![0]));
    // Line faults do not end the lease.
    assert!(host.ping(task.as_mut()).0 >= 7);
}
