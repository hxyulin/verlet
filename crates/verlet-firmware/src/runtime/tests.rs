//! Drives a runtime with whole messages and with bytes, with no host.

use std::{boxed::Box, sync::Mutex, sync::MutexGuard, vec, vec::Vec};

use super::wire::{self, Reader, status};
use super::*;

crate::capabilities! {
    "motor.speed": f32 { roles: [signal], unit: "rad/s", operations: [read, subscribe],
        mirror: static SPEED [read, subscribe], }
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICKS [read, subscribe], }
    "rt.count": u16 { roles: [signal], operations: [read, subscribe],
        mirror: static COUNT [read, subscribe], }
    "rt.flag": bool { roles: [parameter, signal], operations: [read, subscribe],
        mirror: static FLAG [read], }
    "rt.hidden": i32 { roles: [signal], operations: [read, subscribe],
        mirror: static HIDDEN [read, subscribe], }
}

crate::swd_parameters! {
    static SWD;
    fn start_parameters();
    KP: "motor.kp": f32 = 0.5, range = 0.0..=2.0, unit = "A/(rad/s)";
}

crate::expose! {
    static CATALOG;
    "motor.speed": [read, subscribe];
    "loop.ticks": [read, subscribe];
    "rt.count": [read, subscribe];
    "rt.flag": [read, subscribe];
    "motor.kp": [read];
}

const SPEED_H: u16 = 0;
const TICKS_H: u16 = 1;
const COUNT_H: u16 = 2;
const FLAG_H: u16 = 3;
const KP_H: u16 = 4;
const LEASE: u32 = 0x1234_5678;

/// The mirrors are statics, so one runtime test runs at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq)]
struct Sample {
    stream: u16,
    sequence: u32,
    time_us: u64,
    values: Vec<u8>,
}

struct Bench {
    sampler: Sampler<'static>,
    port: Port<'static>,
    now_us: u64,
    tag: u32,
    samples: Vec<Sample>,
    _serial: MutexGuard<'static, ()>,
}

fn bench_with<const SETS: usize, const QUEUE: usize>(config: Config) -> Bench {
    let serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = Box::leak(Box::new(start_parameters()));
    });
    HIDDEN.publish(-1);
    let runtime = Box::leak(Box::new(Runtime::<SETS, QUEUE>::new(&CATALOG, config)));
    let (sampler, port) = runtime.split();
    Bench {
        sampler,
        port,
        now_us: 4_200_000,
        tag: 0,
        samples: Vec::new(),
        _serial: serial,
    }
}

fn config() -> Config {
    Config {
        tick_us: 1_000,
        ..Config::DEFAULT
    }
}

fn bench() -> Bench {
    let mut bench = bench_with::<4, 1024>(config());
    bench.hello();
    bench
}

fn message(kind: u8, lease: u32, tag: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend(lease.to_le_bytes());
    out.extend(tag.to_le_bytes());
    out.extend(body);
    out
}

fn handles(list: &[u16]) -> Vec<u8> {
    list.iter()
        .flat_map(|handle| handle.to_le_bytes())
        .collect()
}

fn subscribe_body(slot: u8, period: u16, list: &[u16]) -> Vec<u8> {
    let mut body = vec![slot];
    body.extend(period.to_le_bytes());
    body.push(list.len() as u8);
    body.extend(handles(list));
    body
}

impl Bench {
    /// One control tick, one millisecond later.
    fn tick(&mut self) {
        self.now_us += 1_000;
        self.sampler.sample(self.now_us);
    }

    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.tick();
        }
    }

    /// Sends everything the port has. Returns the reply among it, if any.
    fn drain(&mut self) -> Option<Vec<u8>> {
        let mut reply = None;
        while let Some(message) = self.port.pending_message() {
            let message = message.to_vec();
            self.port.sent();
            if message[0] == wire::SAMPLE {
                let mut body = Reader(&message[1..]);
                assert_eq!(body.u32(), Some(LEASE));
                self.samples.push(Sample {
                    stream: body.u16().unwrap(),
                    sequence: body.u32().unwrap(),
                    time_us: body.u64().unwrap(),
                    values: body.0.to_vec(),
                });
            } else {
                assert!(
                    reply.replace(message).is_none(),
                    "two replies to one request"
                );
            }
        }
        reply
    }

    fn send(&mut self, kind: u8, lease: u32, tag: u32, body: &[u8]) {
        self.port
            .receive_message(&message(kind, lease, tag, body), self.now_us);
    }

    /// Runs one request to its reply, ticking while the reply waits for the
    /// sampler. Returns the status and the body after it.
    fn request(&mut self, kind: u8, body: &[u8]) -> (u8, Vec<u8>) {
        self.tag += 1;
        let tag = self.tag;
        self.send(kind, LEASE, tag, body);
        for _ in 0..8 {
            if let Some(reply) = self.drain() {
                let mut head = Reader(&reply);
                assert_eq!(head.u8(), Some(kind | wire::REPLY));
                assert_eq!((head.u32(), head.u32()), (Some(LEASE), Some(tag)));
                return (head.u8().unwrap(), head.0.to_vec());
            }
            self.tick();
        }
        panic!("no reply to kind {kind:#x}");
    }

    fn done(&mut self, kind: u8, body: &[u8]) -> Vec<u8> {
        let (code, body) = self.request(kind, body);
        assert_eq!(code, status::DONE, "kind {kind:#x}");
        body
    }

    fn hello(&mut self) -> Vec<u8> {
        self.done(wire::HELLO, &[wire::VERSION])
    }

    /// Returns the stream, the ended stream's final sequence and the cutover time.
    fn subscribe(&mut self, slot: u8, period: u16, list: &[u16]) -> (u16, u32, u64) {
        let reply = self.done(wire::SUBSCRIBE, &subscribe_body(slot, period, list));
        let mut reply = Reader(&reply);
        let fields = (
            reply.u16().unwrap(),
            reply.u32().unwrap(),
            reply.u64().unwrap(),
        );
        assert!(reply.is_empty());
        fields
    }

    fn of(&self, stream: u16) -> Vec<&Sample> {
        self.samples.iter().filter(|s| s.stream == stream).collect()
    }

    fn rx_errors(&mut self) -> u16 {
        let reply = self.done(wire::PING, &[]);
        u16::from_le_bytes([reply[8], reply[9]])
    }
}

#[test]
fn hello_reports_the_limits_and_identity_of_the_link() {
    let mut bench = bench_with::<4, 1024>(config());
    bench.ticks(3);
    let info = bench.hello();
    assert_eq!(info.len(), wire::INFO_LEN);
    let mut info = Reader(&info);
    assert_eq!(info.u8(), Some(wire::VERSION));
    assert_eq!(info.u8(), Some(250));
    assert_eq!((info.u8(), info.u8()), (Some(4), Some(32)));
    assert_eq!((info.u16(), info.u16()), (Some(1024), Some(5)));
    assert_eq!(info.u32(), Some(CATALOG.hash(Operations::ALL.0)));
    assert_eq!(info.u32(), Some(1_000));
    // Three control ticks before the lease started.
    assert_eq!((info.u32(), info.u64()), (Some(3), Some(bench.now_us)));
    // No identity is configured.
    assert_eq!(info.0, [0; 28]);
}

#[test]
fn hello_reports_the_boot_id_the_control_task_published() {
    use crate::swd::{BootControl, BootMailbox, Identity};
    let identity: &'static Identity = Box::leak(Box::new(Identity::empty()));
    let mut bench = bench_with::<1, 64>(Config {
        identity: Some(identity),
        ..config()
    });
    // Nothing is published before the control task starts.
    assert_eq!(bench.hello()[28..], [0; 28]);

    let mailbox = Box::leak(Box::new(BootMailbox::empty()));
    let _control = BootControl::new(mailbox, identity, 0x1122_3344_5566_7788, []);
    bench.port.link_down();
    let info = bench.hello();
    assert_eq!(info[28..36], 0x1122_3344_5566_7788_u64.to_le_bytes());
    // A host build has no linker note, so the build ID stays zero.
    assert_eq!(info[36..], [0; 20]);
}

#[test]
fn describe_serves_typed_entries_in_exposure_order() {
    let mut bench = bench();
    let reply = bench.done(wire::DESCRIBE, &0_u16.to_le_bytes());
    assert_eq!(reply[..3], [0, 0, 5]);
    let mut speed = vec![0x08, 0x03, 0x01, 0x0b];
    speed.extend(b"motor.speed\x05rad/s");
    assert_eq!(speed.len(), 21);
    assert_eq!(reply[3..24], speed[..]);

    let mut rest = Reader(&reply[24..]);
    let mut entry = |ty, ops, flags, id: &str, unit: &str| {
        assert_eq!(
            (rest.u8(), rest.u8(), rest.u8()),
            (Some(ty), Some(ops), Some(flags)),
            "{id}"
        );
        let len = usize::from(rest.u8().unwrap());
        assert_eq!(rest.bytes(len), Some(id.as_bytes()));
        let len = usize::from(rest.u8().unwrap());
        assert_eq!(rest.bytes(len), Some(unit.as_bytes()));
    };
    entry(6, 3, 1, "loop.ticks", "");
    entry(4, 3, 1, "rt.count", "");
    // The mirror binds read only, whatever the row lists.
    entry(1, 1, 3, "rt.flag", "");
    // The row exposes read only, whatever the declaration binds.
    entry(8, 1, 0x13, "motor.kp", "A/(rad/s)");
    assert_eq!(
        (rest.u32(), rest.u32()),
        (Some(0.0_f32.to_bits()), Some(2.0_f32.to_bits()))
    );
    assert!(rest.is_empty());
    assert_eq!(reply.len() - 3 - 21 - 15 - 13 - 12, 30);

    // A later page starts where the host asks. Past the end it is empty.
    let reply = bench.done(wire::DESCRIBE, &4_u16.to_le_bytes());
    assert_eq!((reply[..3].to_vec(), reply.len()), (vec![4, 0, 1], 33));
    assert_eq!(bench.done(wire::DESCRIBE, &5_u16.to_le_bytes()), [5, 0, 0]);
    assert_eq!(bench.request(wire::DESCRIBE, &[0]).0, status::MALFORMED);
}

#[test]
fn a_small_message_limit_pages_the_catalog_with_whole_entries() {
    let mut bench = bench_with::<1, 64>(Config {
        max_message: 66,
        ..config()
    });
    bench.hello();
    let (mut first, mut pages) = (0_u16, 0);
    while usize::from(first) < CATALOG.len() {
        let reply = bench.done(wire::DESCRIBE, &first.to_le_bytes());
        assert!(reply.len() + wire::REPLY_HEADER <= 66);
        assert_eq!(reply[..2], first.to_le_bytes());
        assert!(reply[2] > 0, "a page before the end makes progress");
        first += u16::from(reply[2]);
        pages += 1;
    }
    assert_eq!((first, pages), (5, 2));
}

#[test]
fn a_read_returns_each_value_at_its_natural_width() {
    let mut bench = bench();
    SPEED.publish(8.0);
    TICKS.publish(0xdead_beef);
    COUNT.publish(0x1234);
    FLAG.publish(true);
    let mut body = vec![5];
    body.extend(handles(&[KP_H, FLAG_H, COUNT_H, TICKS_H, SPEED_H]));
    let reply = bench.done(wire::READ, &body);
    assert_eq!(reply[..8], bench.now_us.to_le_bytes());
    let mut values = 0.5_f32.to_le_bytes().to_vec();
    values.extend([1, 0x34, 0x12, 0xef, 0xbe, 0xad, 0xde]);
    values.extend(8.0_f32.to_le_bytes());
    assert_eq!(reply[8..], values[..]);
    // No handle is a valid read of the clock alone.
    assert_eq!(bench.done(wire::READ, &[0]).len(), 8);
}

#[test]
fn requests_outside_the_exposure_are_refused_before_any_slot_is_read() {
    let mut bench = bench();
    let read = |list: &[u16]| {
        let mut body = vec![list.len() as u8];
        body.extend(handles(list));
        body
    };
    for (kind, body, code) in [
        (wire::READ, read(&[SPEED_H, 5]), status::UNKNOWN_HANDLE),
        (wire::READ, read(&[u16::MAX]), status::UNKNOWN_HANDLE),
        (wire::READ, vec![2, 0, 0], status::MALFORMED),
        (wire::READ, vec![], status::MALFORMED),
        // The mirror of `rt.flag` binds no subscription, and the row of
        // `motor.kp` exposes none.
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 1, &[SPEED_H, FLAG_H]),
            status::NOT_EXPOSED,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 1, &[KP_H]),
            status::NOT_EXPOSED,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 1, &[9]),
            status::UNKNOWN_HANDLE,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 0, &[SPEED_H]),
            status::ZERO_PERIOD,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(4, 1, &[SPEED_H]),
            status::MALFORMED,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 1, &[]),
            status::MALFORMED,
        ),
        (
            wire::SUBSCRIBE,
            subscribe_body(0, 1, &[SPEED_H; 33]),
            status::MALFORMED,
        ),
        (wire::SUBSCRIBE, vec![0, 1, 0, 2, 0, 0], status::MALFORMED),
        (wire::UNSUBSCRIBE, vec![1, 0], status::UNKNOWN_HANDLE),
        (wire::UNSUBSCRIBE, vec![0, 0], status::UNKNOWN_HANDLE),
        (wire::PING, vec![0], status::MALFORMED),
        (wire::WRITE, vec![0; 18], status::NOT_EXPOSED),
        (wire::STATE, vec![0, 0], status::UNKNOWN),
        // Unknown to a build without the `trace` feature.
        (
            wire::TRACE,
            vec![0, 8],
            if cfg!(feature = "trace") {
                status::NOT_EXPOSED
            } else {
                status::UNKNOWN
            },
        ),
        (0x0a, vec![], status::UNKNOWN),
        (0x7f, vec![], status::UNKNOWN),
    ] {
        assert_eq!(
            bench.request(kind, &body),
            (code, vec![]),
            "kind {kind:#x} {body:?}"
        );
    }
    bench.ticks(20);
    assert_eq!(bench.drain(), None);
    assert!(bench.samples.is_empty(), "a refused set was armed");

    // A link limited to reads refuses every subscription.
    drop(bench);
    let mut bench = bench_with::<4, 1024>(Config {
        operations: Operations::READ,
        ..config()
    });
    bench.hello();
    let reply = bench.done(wire::DESCRIBE, &[0, 0]);
    assert_eq!(
        reply[3..6],
        [0x08, 0x01, 0x01],
        "only effective operations are reported"
    );
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(0, 1, &[SPEED_H]))
            .0,
        status::NOT_EXPOSED
    );
    assert_eq!(bench.done(wire::READ, &read(&[SPEED_H])).len(), 12);
}

#[test]
fn messages_that_cannot_be_requests_get_no_reply() {
    let mut bench = bench();
    for raw in [
        vec![],
        vec![wire::PING, 0x78, 0x56],
        message(wire::RESERVED, LEASE, 9, &[]),
        message(wire::PING | wire::REPLY, LEASE, 9, &[]),
        message(wire::SAMPLE, LEASE, 9, &[]),
    ] {
        bench.port.receive_message(&raw, bench.now_us);
        assert_eq!(bench.drain(), None, "{raw:?}");
    }
    bench.tag = 9;
    assert_eq!(bench.rx_errors(), 5);
}

#[test]
fn a_session_needs_a_hello_and_keeps_one_owner() {
    let mut bench = bench_with::<4, 1024>(config());
    assert_eq!(bench.request(wire::PING, &[]).0, status::NO_SESSION);
    assert_eq!(bench.request(wire::HELLO, &[2]).0, status::UNKNOWN);
    assert_eq!(bench.request(wire::HELLO, &[]).0, status::MALFORMED);
    bench.send(wire::HELLO, 0, 1, &[wire::VERSION]);
    assert_eq!(bench.drain().unwrap()[9], status::MALFORMED);

    bench.tag = 40;
    let info = bench.hello();
    // The same hello during setup returns the same answer.
    bench.ticks(5);
    bench.send(wire::HELLO, LEASE, 41, &[wire::VERSION]);
    assert_eq!(bench.drain().unwrap()[10..], info[..]);
    // Another host waits for the lease to end.
    bench.send(wire::HELLO, 0xaaaa_5555, 1, &[wire::VERSION]);
    let busy = bench.drain().unwrap();
    assert_eq!(busy, {
        let mut reply = message(wire::HELLO | wire::REPLY, 0xaaaa_5555, 1, &[]);
        reply.push(status::BUSY);
        reply
    });
    bench.send(wire::PING, 0xaaaa_5555, 2, &[]);
    assert_eq!(bench.drain().unwrap()[9], status::NO_SESSION);

    // After the first command the hello is no longer a setup retry.
    bench.done(wire::PING, &[]);
    bench.send(wire::HELLO, LEASE, 41, &[wire::VERSION]);
    assert_eq!(bench.drain().unwrap()[9], status::BUSY);
}

#[test]
fn a_duplicate_or_older_tag_is_never_dispatched_again() {
    let mut bench = bench();
    bench.done(wire::PING, &[]);
    let tag = bench.tag;
    for stale in [tag, tag - 1] {
        bench.send(
            wire::SUBSCRIBE,
            LEASE,
            stale,
            &subscribe_body(0, 1, &[SPEED_H]),
        );
        bench.ticks(3);
        assert_eq!(bench.drain(), None);
    }
    assert!(bench.samples.is_empty());
    assert_eq!(bench.rx_errors(), 2);
}

#[test]
fn a_request_behind_a_pending_reply_is_skipped_and_counted() {
    let mut bench = bench();
    bench.send(wire::PING, LEASE, 2, &[]);
    bench.send(wire::READ, LEASE, 3, &[0]);
    let reply = bench.drain().unwrap();
    assert_eq!(
        reply[..9],
        message(wire::PING | wire::REPLY, LEASE, 2, &[])[..]
    );
    bench.tag = 3;
    assert_eq!(bench.rx_errors(), 1);
}

#[test]
fn a_set_samples_its_members_together_with_time_and_sequence() {
    let mut bench = bench();
    let (stream, previous, cutover) = bench.subscribe(0, 10, &[SPEED_H, COUNT_H]);
    assert_eq!((stream, previous), (1, 0), "a new set ended no stream");
    let first = bench.now_us;
    assert_eq!(
        cutover, first,
        "the tick that applied the set also sampled it"
    );
    for i in 0..35_u16 {
        SPEED.publish(f32::from(i));
        COUNT.publish(i);
        bench.tick();
    }
    assert_eq!(bench.drain(), None);
    let samples = bench.of(stream);
    assert_eq!(samples.len(), 4);
    for (n, sample) in samples.iter().enumerate() {
        assert_eq!(sample.sequence, n as u32);
        assert_eq!(sample.time_us, first + 10_000 * n as u64);
        if n > 0 {
            // Both members come from the same tick.
            let i = (10 * n - 1) as u16;
            let mut values = f32::from(i).to_le_bytes().to_vec();
            values.extend(i.to_le_bytes());
            assert_eq!(sample.values, values);
        }
    }
}

crate::capabilities! {
    "rt.second": f32 { roles: [signal], operations: [read, subscribe],
        mirror: static SECOND [read, subscribe], }
    "rt.an-identifier-too-long-for-a-device-with-small-messages": u8 { roles: [signal],
        operations: [read], mirror: static LONG [read], }
}

crate::expose! {
    static WIDE;
    "rt.an-identifier-too-long-for-a-device-with-small-messages": [read];
}

crate::expose! {
    static PAIR;
    "motor.speed": [subscribe];
    "rt.second": [subscribe];
}

#[test]
fn a_sample_message_matches_the_documented_bytes() {
    let serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let runtime = Box::leak(Box::new(Runtime::<1, 64>::new(&PAIR, config())));
    let (mut sampler, mut port) = runtime.split();
    port.receive_message(&message(wire::HELLO, LEASE, 1, &[1]), 4_199_000);
    assert!(port.pending_message().is_some());
    port.sent();
    // The documented request, for the document's handles 5 and 6.
    assert_eq!(
        message(wire::SUBSCRIBE, LEASE, 8, &subscribe_body(0, 10, &[5, 6])),
        [
            0x04, 0x78, 0x56, 0x34, 0x12, 8, 0, 0, 0, 0, 0x0a, 0, 2, 5, 0, 6, 0
        ]
    );
    port.receive_message(
        &message(wire::SUBSCRIBE, LEASE, 2, &subscribe_body(0, 10, &[0, 1])),
        4_199_000,
    );
    SPEED.publish(8.0);
    SECOND.publish(1.5);
    sampler.sample(4_200_000);
    let reply = port.pending_message().unwrap().to_vec();
    assert_eq!(reply[0], wire::SUBSCRIBE | wire::REPLY);
    port.sent();
    assert_eq!(
        port.pending_message().unwrap(),
        [
            0xc0, 0x78, 0x56, 0x34, 0x12, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x16, 0x40,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x41, 0x00, 0x00, 0xc0, 0x3f
        ]
    );
    drop(serial);
}

#[test]
fn replacing_a_set_keeps_its_phase_and_drains_the_old_stream_first() {
    let mut bench = bench();
    let (old, ..) = bench.subscribe(0, 10, &[COUNT_H]);
    let first = bench.now_us;
    bench.ticks(14);
    // The reply waits for the tick that applies the change. Until then the
    // old layout keeps sampling.
    bench.send(
        wire::SUBSCRIBE,
        LEASE,
        3,
        &subscribe_body(0, 10, &[COUNT_H, SPEED_H]),
    );
    bench.tag = 3;
    assert_eq!(bench.drain(), None);
    bench.ticks(6);
    assert_eq!(
        bench.of(old).len(),
        2,
        "the old stream is sent before the reply"
    );
    let reply = bench.drain().unwrap();
    let mut body = Reader(&reply[wire::REPLY_HEADER..]);
    let (new, previous, cutover) = (
        body.u16().unwrap(),
        body.u32().unwrap(),
        body.u64().unwrap(),
    );
    assert_eq!((new, previous, cutover), (2, 2, first + 15_000));
    assert_eq!(bench.of(old).len(), 2);
    // The new stream starts at zero on the old stream's next slot.
    bench.ticks(20);
    bench.drain();
    let times: Vec<_> = bench
        .of(new)
        .iter()
        .map(|s| (s.sequence, s.time_us))
        .collect();
    assert_eq!(
        times,
        [
            (0, first + 20_000),
            (1, first + 30_000),
            (2, first + 40_000)
        ]
    );
    assert!(bench.of(new).iter().all(|s| s.values.len() == 6));

    // A new period starts its own phase at the change.
    let (third, previous, cutover) = bench.subscribe(0, 4, &[COUNT_H]);
    assert_eq!((third, previous), (3, 3));
    bench.ticks(5);
    bench.drain();
    let times: Vec<_> = bench.of(third).iter().map(|s| s.time_us).collect();
    assert_eq!(times, [cutover, cutover + 4_000]);
}

#[test]
fn unsubscribing_reports_the_final_sequence_after_the_last_sample() {
    let mut bench = bench();
    let (a, ..) = bench.subscribe(0, 1, &[COUNT_H]);
    let (b, ..) = bench.subscribe(1, 2, &[SPEED_H]);
    bench.ticks(6);
    bench.send(wire::UNSUBSCRIBE, LEASE, 4, &a.to_le_bytes());
    bench.tag = 4;
    bench.ticks(3);
    let reply = bench.drain().unwrap();
    let mut body = Reader(&reply[wire::REPLY_HEADER..]);
    let (previous, cutover) = (body.u32().unwrap(), body.u64().unwrap());
    let ended = bench.of(a);
    assert_eq!(ended.len() as u32, previous);
    assert_eq!(ended.last().unwrap().sequence + 1, previous);
    assert!(ended.last().unwrap().time_us < cutover);
    // The other set keeps running, and the stream ID is gone.
    let before = bench.of(b).len();
    bench.ticks(10);
    bench.drain();
    assert_eq!(bench.of(a).len() as u32, previous);
    assert_eq!(bench.of(b).len(), before + 5);
    assert_eq!(
        bench.request(wire::UNSUBSCRIBE, &a.to_le_bytes()).0,
        status::UNKNOWN_HANDLE
    );
    let ping = bench.done(wire::PING, &[]);
    assert_eq!(ping[10..], [1, b as u8, 0, 0, 0, 0, 0]);
}

#[test]
fn a_full_ring_drops_whole_records_and_counts_them() {
    let mut bench = bench_with::<1, 64>(config());
    bench.hello();
    // A record of one u16 takes 17 bytes, so three fit in 63 usable bytes.
    let (stream, ..) = bench.subscribe(0, 1, &[COUNT_H]);
    let sent = bench.of(stream).len() as u32;
    for i in 0..10 {
        COUNT.publish(i);
        bench.tick();
    }
    let ping = bench.done(wire::PING, &[]);
    let dropped = u32::from_le_bytes(ping[13..17].try_into().unwrap());
    assert_eq!((ping[10], dropped), (1, 7));
    let sequences: Vec<_> = bench.of(stream).iter().map(|s| s.sequence).collect();
    assert_eq!(sequences, (0..sent + 3).collect::<Vec<_>>());
    // The sequence kept counting, so the host sees the exact loss.
    bench.tick();
    bench.drain();
    assert_eq!(bench.of(stream).last().unwrap().sequence, sent + 10);
    assert_eq!(bench.of(stream).last().unwrap().values, 9_u16.to_le_bytes());
}

#[test]
fn a_set_beyond_the_link_budget_or_the_message_size_is_refused() {
    let mut bench = bench_with::<4, 1024>(Config {
        link: Link::serial(115_200),
        ..config()
    });
    bench.hello();
    // One f32 is 27 framed bytes. 9,216 B/s carries 341 of them per second.
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(0, 2, &[SPEED_H]))
            .0,
        status::OVER_BUDGET
    );
    bench.subscribe(0, 3, &[SPEED_H]);
    // The budget covers every set together.
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(1, 100, &[SPEED_H]))
            .0,
        status::OVER_BUDGET
    );
    // Replacing a set frees its own share first.
    bench.subscribe(0, 4, &[SPEED_H]);
    bench.subscribe(1, 100, &[SPEED_H]);
    drop(bench);

    let mut bench = bench_with::<1, 64>(Config {
        max_message: 66,
        ..config()
    });
    bench.hello();
    // 19 header bytes and 12 f32 values are 67 bytes.
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(0, 1, &[SPEED_H; 12]))
            .0,
        status::TOO_LARGE
    );
    // One value fewer fits the message, and its 59-byte record fits the ring.
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(0, 1, &[SPEED_H; 11]))
            .0,
        status::DONE
    );
    assert_eq!(Link::serial(921_600), Link::bytes_per_second(73_728));
    assert_eq!(Link::serial(2_000_000), Link::bytes_per_second(160_000));
}

#[test]
fn subscriptions_need_a_tick_period() {
    let mut bench = bench_with::<4, 1024>(Config::DEFAULT);
    bench.hello();
    assert_eq!(
        bench
            .request(wire::SUBSCRIBE, &subscribe_body(0, 1, &[SPEED_H]))
            .0,
        status::NOT_EXPOSED
    );
}

#[test]
fn a_lease_ends_three_seconds_after_its_last_ping() {
    let mut bench = bench();
    let (stream, ..) = bench.subscribe(0, 100, &[COUNT_H]);
    bench.ticks(2_030);
    bench.done(wire::PING, &[]);
    bench.ticks(2_870);
    bench.drain();
    let live = bench.of(stream).len();
    assert_eq!(live, 50);

    // The transport stalls. The sampler stops by itself at the deadline.
    bench.ticks(1_000);
    assert_eq!(bench.port.view.control.head.load(Relaxed), {
        // One more record was queued before the deadline, and none after.
        let record = 17;
        (bench.port.view.control.tail.load(Relaxed) + record) % 1024
    });
    // The port then discards what was queued and answers nobody.
    bench.port.poll(bench.now_us);
    assert_eq!(bench.drain(), None);
    assert_eq!(bench.of(stream).len(), live);
    assert_eq!(bench.request(wire::PING, &[]).0, status::NO_SESSION);
    bench.ticks(500);
    assert_eq!(bench.drain(), None);

    // A fresh hello starts clean, with new stream IDs.
    let info = bench.hello();
    assert_eq!(info[20..28], bench.now_us.to_le_bytes());
    let (next, previous, _) = bench.subscribe(0, 100, &[COUNT_H]);
    assert_eq!((next, previous), (stream + 1, 0));
    bench.ticks(150);
    bench.drain();
    assert_eq!(bench.of(stream).len(), live);
    let sequences: Vec<_> = bench.of(next).iter().map(|s| s.sequence).collect();
    assert_eq!(sequences, [0, 1]);
}

#[test]
fn a_lease_ends_with_an_idle_sampler_and_on_link_loss() {
    let mut bench = bench();
    bench.subscribe(0, 1, &[COUNT_H]);
    bench.ticks(3);
    // No tick runs any more. Only the port's timer sees the deadline.
    bench.now_us += wire::LEASE_US;
    bench.port.poll(bench.now_us);
    assert_eq!(bench.drain(), None);
    assert_eq!(bench.request(wire::READ, &[0]).0, status::NO_SESSION);

    bench.hello();
    // The sampler has not applied the disarm, so the slot is not free yet.
    bench.send(
        wire::SUBSCRIBE,
        LEASE,
        bench.tag + 1,
        &subscribe_body(0, 1, &[COUNT_H]),
    );
    bench.tag += 1;
    assert_eq!(bench.drain().unwrap()[9], status::BUSY);
    bench.tick();
    let (stream, ..) = bench.subscribe(0, 1, &[COUNT_H]);
    bench.ticks(3);
    bench.drain();
    assert!(bench.of(stream).len() >= 3);

    // A lost link ends the lease at once, with a reply still queued.
    bench.send(wire::PING, LEASE, bench.tag + 1, &[]);
    bench.port.link_down();
    assert_eq!(bench.drain(), None);
    bench.ticks(5);
    assert_eq!(bench.drain(), None);
    bench.hello();
}

#[test]
fn a_completion_from_before_a_link_loss_does_not_consume_new_output() {
    let mut bench = bench();
    bench.send(wire::PING, LEASE, 2, &[]);
    assert!(bench.port.pending_message().is_some());
    bench.port.link_down();
    bench.tag = 0;
    bench.send(wire::HELLO, LEASE, 1, &[wire::VERSION]);
    // The transport finishes the old transfer late.
    bench.port.sent();
    assert_eq!(
        bench.port.pending_message().unwrap()[0],
        wire::HELLO | wire::REPLY
    );
}

#[test]
fn a_framed_port_takes_bytes_in_any_split() {
    let bench = bench_with::<4, 1024>(config());
    let Bench { port, _serial, .. } = bench;
    let mut port = FramedPort::new(port);
    let mut wire_bytes = Vec::new();
    let mut frame = [0; frame::MAX_FRAME];
    for request in [
        message(wire::HELLO, LEASE, 1, &[wire::VERSION]),
        message(wire::PING, LEASE, 2, &[]),
    ] {
        let len = frame::encode(&request, true, &mut frame).unwrap();
        wire_bytes.push(frame[..len].to_vec());
    }
    // A corrupted frame and line noise are dropped and counted.
    let mut bad = wire_bytes[1].clone();
    bad[3] ^= 0x40;

    let mut received = Vec::new();
    let mut pump = |port: &mut FramedPort<'_>, bytes: &[u8]| {
        for chunk in bytes.chunks(3) {
            port.receive(chunk, 5_000);
            // The transmitter takes one byte at a time.
            while let [byte, ..] = *port.pending() {
                received.push(byte);
                port.advance(1);
            }
        }
    };
    pump(&mut port, &wire_bytes[0]);
    pump(&mut port, &[0x11, 0x22, 0x33, 0]);
    pump(&mut port, &bad);
    port.receive_fault();
    pump(&mut port, &[0x44, 0x55]);
    pump(&mut port, &wire_bytes[1]);

    // The hello reply starts with a delimiter. The ping reply does not.
    assert_eq!(received[0], 0);
    let mut decoder = frame::Decoder::new();
    let replies: Vec<Vec<u8>> = received
        .iter()
        .filter_map(|&byte| decoder.push(byte).map(|frame| frame.unwrap().to_vec()))
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].len(), wire::REPLY_HEADER + wire::INFO_LEN);
    assert_eq!(
        replies[1][..10],
        {
            let mut head = message(wire::PING | wire::REPLY, LEASE, 2, &[]);
            head.push(status::DONE);
            head
        }[..]
    );
    assert_eq!(received.iter().filter(|&&byte| byte == 0).count(), 3);
    // Noise, the bad frame and the reported line fault, each counted once.
    assert_eq!(replies[1][18..20], 3_u16.to_le_bytes());
}

#[test]
fn a_frame_cut_short_by_a_lost_lease_is_followed_by_a_delimiter() {
    let bench = bench();
    let Bench { port, _serial, .. } = bench;
    let mut port = FramedPort::new(port);
    let mut frame = [0; frame::MAX_FRAME];
    let mut send = |port: &mut FramedPort<'_>, request: &[u8], now| {
        let len = frame::encode(request, false, &mut frame).unwrap();
        port.receive(&frame[..len], now);
    };
    send(&mut port, &message(wire::PING, LEASE, 2, &[]), 6_000);
    let mut line = port.pending()[..5].to_vec();
    port.advance(5);
    port.link_down();
    send(&mut port, &message(wire::PING, LEASE, 3, &[]), 7_000);
    line.extend(port.pending());
    let mut decoder = frame::Decoder::new();
    let frames: Vec<_> = line
        .iter()
        .filter_map(|&byte| decoder.push(byte).map(|frame| frame.map(<[u8]>::to_vec)))
        .collect();
    assert!(frames[0].is_err());
    assert_eq!(frames[1].as_ref().unwrap()[9], status::NO_SESSION);
}

/// Ten-byte records that count up, and the rewinds it was asked for.
#[cfg(feature = "trace")]
struct Records {
    next: core::sync::atomic::AtomicU8,
    rewinds: core::sync::atomic::AtomicU8,
}

#[cfg(feature = "trace")]
impl Trace for Records {
    fn drain(&self, rewind: bool, limit: u8, out: &mut [u8]) -> (usize, u8) {
        use core::sync::atomic::Ordering::Relaxed;
        self.rewinds.fetch_add(u8::from(rewind), Relaxed);
        let count = (out.len() / 10).min(usize::from(limit));
        for record in out.as_chunks_mut::<10>().0.iter_mut().take(count) {
            record.fill(self.next.fetch_add(1, Relaxed));
        }
        (count * 10, count as u8)
    }
}

#[cfg(feature = "trace")]
fn records() -> &'static Records {
    Box::leak(Box::new(Records {
        next: 0.into(),
        rewinds: 0.into(),
    }))
}

/// The first sequence and the first byte of each record of a trace reply.
#[cfg(feature = "trace")]
fn trace(bench: &mut Bench, flags: u8, max: u8) -> (u32, Vec<u8>) {
    let reply = bench.done(wire::TRACE, &[flags, max]);
    let mut head = Reader(&reply);
    let (first, count) = (head.u32().unwrap(), head.u8().unwrap());
    assert_eq!(head.0.len(), usize::from(count) * 10);
    (first, head.0.iter().step_by(10).copied().collect())
}

#[cfg(feature = "trace")]
#[test]
fn a_trace_request_takes_one_bounded_batch_and_numbers_it() {
    let source = records();
    let mut bench = bench_with::<4, 1024>(Config {
        trace: Some(source),
        ..config()
    });
    bench.hello();
    for body in [vec![], vec![0], vec![2, 8], vec![0, 8, 0]] {
        assert_eq!(
            bench.request(wire::TRACE, &body),
            (status::MALFORMED, vec![])
        );
    }
    assert_eq!(trace(&mut bench, 0, 3), (0, vec![0, 1, 2]));
    assert_eq!(trace(&mut bench, 0, 0), (3, vec![]));
    // A message holds 235 bytes of records, whatever the host asks for.
    let (first, batch) = trace(&mut bench, wire::TRACE_REWIND, 255);
    assert_eq!((first, batch.len(), batch[0]), (3, 23, 3));
    assert_eq!(trace(&mut bench, 0, 1), (26, vec![26]));
    assert_eq!(source.rewinds.load(Relaxed), 1);

    // The count continues in the next lease, and a read still works.
    bench.port.link_down();
    bench.hello();
    assert_eq!(trace(&mut bench, 0, 1), (27, vec![27]));
    let read = bench.done(wire::READ, &[&[1][..], &handles(&[TICKS_H])].concat());
    assert_eq!(read.len(), 12);
}

#[cfg(feature = "trace")]
#[test]
fn trace_replies_stay_inside_what_the_link_has_left() {
    let mut bench = bench_with::<4, 1024>(Config {
        // 1,125 bytes per second for trace, with no set subscribed.
        link: Link::bytes_per_second(1_000),
        trace: Some(records()),
        ..config()
    });
    bench.hello();
    // One whole frame at first, and nothing more at the same instant.
    assert_eq!(trace(&mut bench, 0, 255).1.len(), 23);
    assert_eq!(trace(&mut bench, 0, 255), (23, vec![]));
    // 112 bytes later: a 20-byte envelope and nine records.
    bench.ticks(100);
    assert_eq!(trace(&mut bench, 0, 255).1.len(), 9);

    // A set that takes the whole budget leaves trace the 125-byte reserve.
    COUNT.publish(1);
    bench.subscribe(0, 25, &[COUNT_H]);
    assert_eq!(trace(&mut bench, 0, 255).1.len(), 0);
    bench.ticks(1_000);
    assert_eq!(trace(&mut bench, 0, 255).1.len(), 10);
    // The samples kept their 25-tick period meanwhile.
    assert_eq!(bench.of(1).len(), 41);
}

#[test]
fn the_wake_hook_runs_when_the_port_has_work() {
    use core::sync::atomic::AtomicU32;
    static WAKES: AtomicU32 = AtomicU32::new(0);
    let mut bench = bench_with::<1, 64>(Config {
        wake: Some(|| {
            WAKES.fetch_add(1, Relaxed);
        }),
        ..config()
    });
    bench.hello();
    bench.ticks(5);
    assert_eq!(WAKES.load(Relaxed), 0);
    bench.subscribe(0, 2, &[COUNT_H]);
    let applied = WAKES.load(Relaxed);
    assert_eq!(applied, 1);
    bench.drain();
    bench.ticks(4);
    assert_eq!(WAKES.load(Relaxed), applied + 2);
}

#[test]
#[should_panic(expected = "does not fit one message")]
fn a_catalog_entry_must_fit_the_configured_message() {
    LONG.publish(0);
    // The entry is 63 bytes behind a 13-byte prefix.
    let _ = Runtime::<1, 64>::new(&WIDE, Config::DEFAULT);
    let _ = Runtime::<1, 64>::new(
        &WIDE,
        Config {
            max_message: 75,
            ..Config::DEFAULT
        },
    );
}

#[test]
#[should_panic(expected = "hello or ping reply")]
fn the_message_limit_must_hold_a_ping_reply_for_every_set() {
    let _ = Runtime::<40, 64>::new(&CATALOG, config());
}

#[test]
#[should_panic(expected = "hello or ping reply")]
fn the_message_limit_must_hold_a_hello_reply() {
    let _ = Runtime::<1, 64>::new(
        &CATALOG,
        Config {
            max_message: 65,
            ..config()
        },
    );
}

#[test]
fn the_default_runtime_stays_inside_its_ram_estimate() {
    // 1,024 ring bytes, 4 sets, two 250-byte message buffers and state.
    let size = size_of::<Runtime<4, 1024>>();
    std::eprintln!(
        "runtime {size}, framed port {}",
        size_of::<FramedPort<'static>>()
    );
    assert!(size <= 2_560, "{size} bytes");
    assert!(size_of::<FramedPort<'static>>() <= 704);
}

use core::sync::atomic::Ordering::Relaxed;
