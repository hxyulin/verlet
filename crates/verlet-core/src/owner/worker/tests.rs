use super::*;
use crate::probe::{MemorySignal, ProbeMemory};
use crate::provider::Driver;
use crate::{GapReason, MemoryRead, MemoryType, Receive, Watch, WatchEvent};
use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex};
use std::thread;

const RAM: u64 = 0x2400_0000;
const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Open,
    Read(u64, usize),
    Scatter(Vec<u64>),
    Close,
    Teardown,
}
use Event::{Close, Open, Read, Scatter, Teardown};

#[derive(Default)]
struct Bus {
    words: BTreeMap<u64, u32>,
    faults: BTreeSet<u64>,
    refuse_open: bool,
    lost: bool,
    /// Number of transfers to let through before blocking.
    budget: Option<usize>,
    log: Vec<Event>,
}

/// A simulated board. Tests keep a second handle to change it and read its log.
#[derive(Clone, Default)]
struct Board(Arc<(Mutex<Bus>, Condvar)>);

impl Board {
    fn edit<T>(&self, change: impl FnOnce(&mut Bus) -> T) -> T {
        let result = change(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
        result
    }

    fn set(&self, word: u64, value: u32) {
        self.edit(|bus| bus.words.insert(RAM + word * 4, value));
    }

    fn take_log(&self) -> Vec<Event> {
        self.edit(|bus| std::mem::take(&mut bus.log))
    }

    fn wait_for(&self, condition: impl Fn(&Bus) -> bool) {
        let (bus, timeout) = self
            .0
            .1
            .wait_timeout_while(self.0.0.lock().unwrap(), WAIT, |bus| !condition(bus))
            .unwrap();
        assert!(!timeout.timed_out(), "log: {:?}", bus.log);
    }
}

struct Probe(Board);

impl Drop for Probe {
    fn drop(&mut self) {
        self.0.edit(|bus| bus.log.push(Teardown));
    }
}

impl MemoryDevice for Probe {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        self.0.edit(|bus| {
            if bus.refuse_open {
                return Err(SourceError::Failed("open".into()));
            }
            bus.log.push(Open);
            Ok(())
        })?;
        Ok(Box::new(Lent(&self.0)))
    }
}

struct Lent<'a>(&'a Board);

impl Memory for Lent<'_> {
    fn read_scattered(&mut self, words: &mut [(u64, u32)]) -> Result<(), SourceError> {
        self.0.edit(|bus| {
            bus.log.push(Scatter(words.iter().map(|p| p.0).collect()));
            if bus.lost {
                return Err(SourceError::Disconnected);
            }
            for (address, value) in words {
                if bus.faults.contains(address) {
                    return Err(SourceError::Failed("fault".into()));
                }
                *value = bus.words.get(address).copied().unwrap_or(0);
            }
            Ok(())
        })
    }

    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        self.0.edit(|bus| bus.log.push(Read(address, words.len())));
        let (lock, wake) = &*self.0.0;
        let mut bus = wake
            .wait_timeout_while(lock.lock().unwrap(), WAIT, |bus| bus.budget == Some(0))
            .unwrap()
            .0;
        if let Some(budget) = &mut bus.budget {
            *budget -= 1;
        }
        if bus.lost {
            return Err(SourceError::Disconnected);
        }
        for (address, word) in (address..).step_by(4).zip(words) {
            if bus.faults.contains(&address) {
                return Err(SourceError::Failed("fault".into()));
            }
            *word = bus.words.get(&address).copied().unwrap_or(0);
        }
        Ok(())
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.0.edit(|bus| bus.log.push(Close));
    }
}

fn owner(signals: &[(&str, MemoryRead)]) -> SessionOwner {
    let signals = signals
        .iter()
        .map(|(name, read)| MemorySignal {
            id: name.parse().unwrap(),
            read: read.clone(),
            unit: None,
            max_rate_hz: Some(1000),
        })
        .collect();
    let owner = ProbeMemory::new("STM32H723VG")
        .unwrap()
        .layout("board".parse().unwrap(), signals)
        .unwrap()
        .into_owner();
    owner.enable_queue(false).unwrap();
    owner
}

fn u32_at(word: u64) -> MemoryRead {
    MemoryRead::at(RAM + word * 4, MemoryType::U32)
}

fn enable_scatter(session: &Session) {
    let mut state = session.shared.lock();
    state.live.as_mut().unwrap().queue.as_mut().unwrap().scatter = true;
}

/// Runs scheduler turns on the test thread. Schedules use 2 and 4 Hz, so the
/// real time spent between steps cannot reach another deadline.
struct Bench {
    owner: SessionOwner,
    session: Session,
    schedule: Schedule,
    board: Board,
}

impl Bench {
    fn new(signals: &[(&str, MemoryRead)]) -> Self {
        let owner = owner(signals);
        let session = owner.open().unwrap();
        Self {
            owner,
            session,
            schedule: Schedule::default(),
            board: Board::default(),
        }
    }

    fn clock_ms(&self, ms: u64) {
        self.session
            .shared
            .with_driver(|driver| {
                *driver = Driver::Uncached(Instant::now() - Duration::from_millis(ms));
                Ok(())
            })
            .unwrap();
    }

    fn watch(&self, name: &str, rate_hz: u32) -> Watch {
        self.session.watch(&name.parse().unwrap(), rate_hz).unwrap()
    }

    /// Queue a read as `Session::read` does, without waiting for its reply.
    fn submit(&self, name: &str) -> mpsc::Receiver<ReadResult> {
        let id = name.parse().unwrap();
        let entry = self.session.entry(&id).unwrap();
        let mut state = self.session.shared.lock();
        let live = state.live.as_mut().unwrap();
        let Plan::MemoryRead(read) = &live.plans[entry.first_route.0] else {
            panic!("expected a memory read")
        };
        let snapshot = live.driver.reserve_memory(entry, read);
        live.queue
            .as_mut()
            .unwrap()
            .submit(Request::One(snapshot))
            .unwrap()
    }

    /// Run one turn. Return the transfers it made, or `None` when idle.
    fn turn(&mut self) -> Option<Vec<Event>> {
        let step = self.schedule.next(&mut self.session.shared.lock());
        let Step::Run(work) = step else { return None };
        self.owner
            .perform(work, &mut Lent(&self.board), &mut self.schedule);
        let mut log = self.board.take_log();
        assert_eq!(log.pop(), Some(Close));
        Some(log)
    }

    fn drain(&mut self) -> Vec<Event> {
        std::iter::from_fn(|| self.turn()).flatten().collect()
    }
}

fn sample(watch: &mut Watch) -> (u64, u64, Value) {
    match watch.poll() {
        Ok(Some(WatchEvent::Sample(s))) => (s.sequence, s.time_us, s.value),
        other => panic!("expected a sample, got {other:?}"),
    }
}

fn gap(watch: &mut Watch) -> String {
    match watch.poll() {
        Ok(Some(WatchEvent::Gap {
            reason: GapReason::Source(reason),
            count: 1,
            ..
        })) => reason,
        other => panic!("expected a source gap, got {other:?}"),
    }
}

#[test]
fn lanes_and_rates_on_one_word_share_a_transfer_and_fail_separately() {
    let mut bench = Bench::new(&[
        ("low", MemoryRead::at(RAM, MemoryType::U8)),
        ("flag", MemoryRead::at(RAM + 1, MemoryType::Bool)),
        ("high", MemoryRead::at(RAM + 2, MemoryType::I16)),
        ("next", MemoryRead::at(RAM + 4, MemoryType::F32)),
    ]);
    bench.board.set(0, 0xfffe_0207);
    bench.board.set(1, 1.5f32.to_bits());
    bench.clock_ms(10_100);
    let mut watches = ["low", "low", "flag", "high", "next"]
        .into_iter()
        .zip([4, 2, 4, 4, 4])
        .map(|(name, rate)| bench.watch(name, rate))
        .collect::<Vec<_>>();
    assert_eq!(bench.drain(), [Read(RAM, 2)]);
    let [low, slow, flag, high, next] = &mut watches[..] else {
        unreachable!()
    };
    let (sequence, time_us, value) = sample(low);
    assert_eq!((sequence, value), (0, Value::U8(7)));
    assert!((10_100_000..10_250_000).contains(&time_us));
    // Every value in the block carries the time its transfer completed.
    assert_eq!(sample(slow), (0, time_us, Value::U8(7)));
    assert_eq!(sample(high), (0, time_us, Value::I16(-2)));
    assert_eq!(sample(next), (0, time_us, Value::F32(1.5)));
    assert_eq!(gap(flag), "invalid_bool");
    // The slower watch sits out the next 4 Hz slot. A bad value ends no watch.
    bench.board.set(0, 0x0001_0109);
    bench.clock_ms(10_300);
    assert_eq!(bench.drain(), [Read(RAM, 2)]);
    assert_eq!(sample(low).2, Value::U8(9));
    assert_eq!(slow.poll(), Ok(None));
    assert_eq!(sample(flag).2, Value::Bool(true));
}

#[test]
fn watches_opened_apart_converge_on_shared_deadlines() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(1)), ("c", u32_at(2))]);
    let mut watches = Vec::new();
    // Each watch opens at a different phase and still samples at once.
    for (i, (name, at_ms, rate)) in [("a", 7_010, 4), ("b", 7_060, 4), ("c", 7_110, 2)]
        .into_iter()
        .enumerate()
    {
        bench.clock_ms(at_ms);
        watches.push(bench.watch(name, rate));
        assert_eq!(bench.drain(), [Read(RAM + i as u64 * 4, 1)]);
        let (sequence, time_us, _) = sample(&mut watches[i]);
        assert_eq!(sequence, 0);
        assert!((at_ms * 1000..at_ms * 1000 + 100_000).contains(&time_us));
    }
    // The next slots coincide exactly, including across the two rates.
    assert_eq!(
        watches.iter().map(Watch::next_due_us).collect::<Vec<_>>(),
        [Some(7_250_000), Some(7_250_000), Some(7_500_000)]
    );
    bench.clock_ms(7_200);
    assert_eq!(bench.drain(), []);
    bench.clock_ms(7_260);
    assert_eq!(bench.drain(), [Read(RAM, 2)]);
    bench.clock_ms(7_510);
    assert_eq!(bench.drain(), [Read(RAM, 3)]);
    for (watch, slots) in watches.iter_mut().zip([2, 2, 1]) {
        for sequence in 1..=slots {
            let due = watch.next_due_us().unwrap();
            let (actual, time_us, _) = sample(watch);
            assert_eq!(actual, sequence);
            assert!(time_us >= due, "sampled before its deadline");
        }
        assert_eq!(watch.poll(), Ok(None));
    }
    // A stall still reports exactly the slots this reader missed.
    bench.clock_ms(8_260);
    bench.drain();
    assert!(matches!(
        watches[0].poll(),
        Ok(Some(WatchEvent::Gap {
            sequence: 3,
            count: 2,
            reason: GapReason::LatePoll,
            ..
        }))
    ));
    assert_eq!(sample(&mut watches[0]).0, 5);
}

#[test]
fn scatter_reads_only_due_words_and_decodes_each_lane() {
    let mut bench = Bench::new(&[
        ("far", u32_at(300)),
        ("low", MemoryRead::at(RAM, MemoryType::U8)),
        ("high", MemoryRead::at(RAM + 2, MemoryType::I16)),
        ("slow", u32_at(7)),
    ]);
    enable_scatter(&bench.session);
    bench.board.set(300, 42);
    bench.board.set(0, 0xfffe_0009);
    bench.clock_ms(10_010);
    let mut far = bench.watch("far", 4);
    let mut low = bench.watch("low", 4);
    let mut high = bench.watch("high", 4);
    let mut slow = bench.watch("slow", 2);
    assert_eq!(bench.drain(), [Scatter(vec![RAM, RAM + 28, RAM + 1200])]);
    let (seq, time, value) = sample(&mut far);
    assert_eq!((seq, value), (0, Value::U32(42)));
    assert_eq!(sample(&mut low), (0, time, Value::U8(9)));
    assert_eq!(sample(&mut high), (0, time, Value::I16(-2)));
    assert_eq!(sample(&mut slow).1, time);
    bench.clock_ms(10_260);
    assert_eq!(bench.drain(), [Scatter(vec![RAM, RAM + 1200])]);
    assert_eq!(slow.poll(), Ok(None));
}

#[test]
fn scatter_discards_partial_results_before_retry_and_disconnects_on_loss() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(8)), ("c", u32_at(32))]);
    enable_scatter(&bench.session);
    bench.clock_ms(10_010);
    let [mut a, mut b, mut c] = ["a", "b", "c"].map(|name| bench.watch(name, 4));
    bench.board.edit(|bus| bus.faults.insert(RAM + 32));
    assert_eq!(
        bench.turn().unwrap(),
        [Scatter(vec![RAM, RAM + 32, RAM + 128])]
    );
    assert_eq!(a.poll(), Ok(None));
    bench.board.set(0, 75);
    assert_eq!(
        bench.drain(),
        [Read(RAM, 1), Read(RAM + 32, 1), Read(RAM + 128, 1)]
    );
    assert_eq!(sample(&mut a).2, Value::U32(75));
    assert_eq!(
        b.poll(),
        Err(Error::Source(SourceError::Failed("fault".into())))
    );
    assert_eq!(sample(&mut c).2, Value::U32(0));
    bench.clock_ms(10_260);
    bench.board.edit(|bus| bus.lost = true);
    assert_eq!(bench.drain(), [Scatter(vec![RAM, RAM + 128])]);
    assert_eq!(a.poll(), Err(disconnected()));
    assert_eq!(c.poll(), Err(disconnected()));
}

#[test]
fn read_many_preflights_and_preserves_order_duplicates_and_freshness() {
    let board = Board::default();
    let signals = [("a", u32_at(0)), ("b", u32_at(1)), ("c", u32_at(100))];
    with_worker(&signals, &board, |session| {
        enable_scatter(&session);
        let [a, b, c, missing] =
            ["a", "b", "c", "missing"].map(|name| name.parse::<crate::CapabilityId>().unwrap());
        assert!(session.read_many(&[a.clone(), missing]).is_err());
        assert!(session.read_many(&[]).unwrap().is_empty());
        assert!(board.take_log().is_empty());
        board.set(0, 1);
        board.set(100, 23);
        let rows = session
            .read_many(&[c.clone(), a.clone(), c.clone()])
            .unwrap();
        assert_eq!(board.take_log(), [Open, Scatter(vec![RAM, RAM + 400])]);
        assert!(rows.iter().all(|row| row.time_us == rows[0].time_us));
        assert_eq!(
            rows.iter().map(|r| r.value.clone()).collect::<Vec<_>>(),
            [Value::U32(23), Value::U32(1), Value::U32(23)]
        );
        board.set(0, 2);
        assert_eq!(
            session.read_many(&[b, a.clone()]).unwrap()[1].value,
            Value::U32(2)
        );
        assert_eq!(board.take_log(), [Read(RAM, 2)]);
        board.edit(|bus| bus.faults.insert(RAM + 400));
        assert_eq!(
            session.read_many(&[a, c]),
            Err(Error::Source(SourceError::Failed("fault".into())))
        );
        assert_eq!(read(&session, "a"), Ok(Value::U32(2)));
        assert_eq!(
            board.take_log(),
            [Scatter(vec![RAM, RAM + 400]), Close, Open, Read(RAM, 1)]
        );
    });
}

#[test]
fn a_faulty_word_ends_only_its_own_watches() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(1)), ("c", u32_at(2))]);
    for word in 0..3 {
        bench.board.set(word, word as u32 + 10);
    }
    bench.board.edit(|bus| bus.faults.insert(RAM + 4));
    bench.clock_ms(10_010);
    let mut a = bench.watch("a", 4);
    let mut bad = [bench.watch("b", 4), bench.watch("b", 2)];
    let mut c = bench.watch("c", 4);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 3)]);
    assert_eq!(a.poll(), Ok(None));
    // Retries alternate with queued reads and finish before slots due later.
    let reply = bench.submit("a");
    bench.clock_ms(10_260);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 1)]);
    assert_eq!(
        reply.try_recv().unwrap().unwrap()[0].1.as_ref(),
        &Value::U32(10)
    );
    assert_eq!(
        bench.drain(),
        [
            Read(RAM, 1),
            Read(RAM + 4, 1),
            Read(RAM + 8, 1),
            // Rotation resumes after the watch that chose the failed block.
            Read(RAM + 8, 1),
            Read(RAM, 1),
        ]
    );
    for watch in &mut bad {
        assert_eq!(
            watch.poll(),
            Err(Error::Source(SourceError::Failed("fault".into())))
        );
    }
    for (watch, value) in [(&mut a, 10), (&mut c, 12)] {
        let first = sample(watch);
        let second = sample(watch);
        assert_eq!((first.0, first.2), (0, Value::U32(value)));
        assert_eq!((second.0, second.2), (1, Value::U32(value)));
        assert!(first.1 < second.1);
        assert_eq!(watch.poll(), Ok(None));
    }
}

#[test]
fn watches_dropped_after_a_failed_block_are_not_retried() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(1))]);
    bench.board.edit(|bus| bus.faults.insert(RAM + 4));
    bench.clock_ms(10_010);
    let mut a = bench.watch("a", 4);
    let b = bench.watch("b", 4);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 2)]);
    drop(b);
    assert_eq!(bench.drain(), [Read(RAM, 1)]);
    assert_eq!(sample(&mut a).0, 0);
}

#[test]
fn one_shot_reads_stay_fresh_and_alternate_with_blocks() {
    let mut bench = Bench::new(&[
        ("a", u32_at(0)),
        ("far", u32_at(100)),
        ("b", u32_at(1)),
        ("farther", u32_at(200)),
    ]);
    bench.clock_ms(10_010);
    let _watches = ["a", "far", "b", "farther"].map(|name| bench.watch(name, 4));
    bench.board.set(0, 1);
    let replies = [bench.submit("a"), bench.submit("a")];
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 2)]);
    // A value polled after submission is not reused, even for the same word.
    bench.board.set(0, 2);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 1)]);
    assert_eq!(bench.turn().unwrap(), [Read(RAM + 400, 1)]);
    bench.board.set(0, 3);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 1)]);
    assert_eq!(bench.turn().unwrap(), [Read(RAM + 800, 1)]);
    assert_eq!(bench.turn(), None);
    for (reply, value) in replies.iter().zip([2, 3]) {
        assert_eq!(
            reply.try_recv().unwrap().unwrap()[0].1.as_ref(),
            &Value::U32(value)
        );
    }
}

#[test]
fn an_overloaded_worker_still_rotates_through_every_block() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(50)), ("c", u32_at(100))]);
    bench.clock_ms(10_010);
    let _watches = [("a", 4), ("b", 4), ("c", 2)].map(|(name, rate)| bench.watch(name, rate));
    // Every watch is due again before each turn.
    for (turn, word) in [0, 50, 100, 0, 50, 100].into_iter().enumerate() {
        bench.clock_ms(10_510 + turn as u64 * 500);
        assert_eq!(bench.turn().unwrap(), [Read(RAM + word * 4, 1)]);
    }
}

#[test]
fn an_overloaded_block_does_not_take_one_turn_per_member() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(1)), ("c", u32_at(100))]);
    bench.clock_ms(10_010);
    let _watches = ["a", "b", "c"].map(|name| bench.watch(name, 4));
    for turn in 0..6 {
        bench.clock_ms(10_510 + turn * 500);
        let expected = if turn % 2 == 0 {
            Read(RAM, 2)
        } else {
            Read(RAM + 400, 1)
        };
        assert_eq!(bench.turn().unwrap(), [expected]);
    }
}

#[test]
fn pointer_chains_run_alone_and_validate_each_step() {
    let mut bench = Bench::new(&[
        ("a", u32_at(0)),
        ("chain", u32_at(1).dereference(4)),
        ("b", u32_at(2)),
    ]);
    bench.board.set(1, RAM as u32 + 40);
    bench.board.set(11, 77);
    bench.clock_ms(10_010);
    let mut watches = ["a", "chain", "b"].map(|name| bench.watch(name, 4));
    // The pointer slot does not bridge the words on either side of it.
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 1)]);
    assert_eq!(bench.turn().unwrap(), [Read(RAM + 4, 1), Read(RAM + 44, 1)]);
    assert_eq!(bench.turn().unwrap(), [Read(RAM + 8, 1)]);
    assert_eq!(sample(&mut watches[1]).2, Value::U32(77));
    for (now, pointer, reason) in [
        (10_260, 0, "null_pointer"),
        (10_510, 0x4000_0000, "invalid_scalar_address"),
    ] {
        bench.board.set(1, pointer);
        bench.clock_ms(now);
        assert!(bench.drain().contains(&Read(RAM + 4, 1)));
        assert_eq!(gap(&mut watches[1]), reason);
    }
}

struct Disconnect(Session);

impl Drop for Disconnect {
    fn drop(&mut self) {
        self.0.shared.disconnect();
    }
}

/// Runs the real worker loop on its own thread until the test disconnects it.
fn with_worker(signals: &[(&str, MemoryRead)], board: &Board, test: impl FnOnce(Session)) {
    let owner = owner(signals);
    let session = owner.open().unwrap();
    let mut probe = Probe(board.clone());
    thread::scope(|scope| {
        scope.spawn(move || owner.run_probe(&mut probe));
        // Also stop the worker if an assertion fails, or the scope never ends.
        let _stop = Disconnect(session.clone());
        test(session);
    });
}

fn read(session: &Session, name: &str) -> Result<Value, Error> {
    session.read(&name.parse().unwrap()).map(|r| r.value)
}

#[test]
fn one_interface_serves_the_connection_until_teardown() {
    let board = Board::default();
    with_worker(
        &[("a", u32_at(0)), ("null", u32_at(1).dereference(0))],
        &board,
        |session| {
            for value in 0..20 {
                board.set(0, value);
                assert_eq!(read(&session, "a"), Ok(Value::U32(value)));
            }
            // A bad pointer is a completed transfer and keeps the interface.
            assert_eq!(
                read(&session, "null"),
                Err(Error::Source(SourceError::Gap("null_pointer".into())))
            );
            let mut watch = session.watch(&"a".parse().unwrap(), 100).unwrap();
            for _ in 0..3 {
                assert!(matches!(
                    watch.recv_timeout(WAIT),
                    Ok(Receive::Event(
                        WatchEvent::Sample(_) | WatchEvent::Gap { .. }
                    ))
                ));
            }
        },
    );
    let log = board.take_log();
    assert_eq!(log.first(), Some(&Open));
    assert!(
        log[1..log.len() - 2]
            .iter()
            .all(|e| matches!(e, Read(_, 1)))
    );
    assert!(log.len() >= 26);
    assert_eq!(log[log.len() - 2..], [Close, Teardown]);
}

#[test]
fn a_failed_transfer_reopens_the_interface_for_the_next_request() {
    let board = Board::default();
    board.edit(|bus| {
        bus.faults.insert(RAM + 4);
        bus.refuse_open = true;
    });
    let failed = |reason: &str| Err(Error::Source(SourceError::Failed(reason.into())));
    with_worker(&[("a", u32_at(0)), ("bad", u32_at(1))], &board, |session| {
        assert_eq!(read(&session, "a"), failed("open"));
        board.edit(|bus| bus.refuse_open = false);
        assert_eq!(read(&session, "a"), Ok(Value::U32(0)));
        assert_eq!(read(&session, "bad"), failed("fault"));
        assert_eq!(read(&session, "a"), Ok(Value::U32(0)));
    });
    assert_eq!(
        board.take_log(),
        [
            Open,
            Read(RAM, 1),
            Read(RAM + 4, 1),
            Close,
            Open,
            Read(RAM, 1),
            Close,
            Teardown
        ]
    );
}

#[test]
fn closing_during_a_block_wakes_readers_and_discards_its_retries() {
    let board = Board::default();
    board.edit(|bus| bus.budget = Some(0));
    let signals = [("a", u32_at(0)), ("b", u32_at(1))];
    with_worker(&signals, &board, |session| {
        let watch = |name: &str| session.watch(&name.parse().unwrap(), 1000).unwrap();
        thread::scope(|scope| {
            // Hold one read until both watches are due, then hold their block.
            let first = scope.spawn(|| read(&session, "a"));
            board.wait_for(|bus| bus.log.len() == 2);
            let mut watches = [watch("a"), watch("b")];
            board.edit(|bus| bus.budget = Some(1));
            assert_eq!(first.join().unwrap(), Ok(Value::U32(0)));
            board.wait_for(|bus| bus.log.len() == 3);
            let queued = scope.spawn(|| read(&session, "b"));
            while session.shared.queued_reads() == 0 {
                thread::yield_now();
            }
            session.shared.disconnect();
            assert_eq!(queued.join().unwrap(), Err(disconnected()));
            for watch in &mut watches {
                while let Ok(event) = watch.recv_timeout(WAIT) {
                    assert!(matches!(event, Receive::Event(WatchEvent::Gap { .. })));
                }
                assert_eq!(watch.recv_timeout(WAIT), Ok(Receive::Closed));
            }
        });
        // The late transfer fails, but nobody is left to retry for.
        board.edit(|bus| {
            bus.faults.insert(RAM);
            bus.budget = None;
        });
    });
    assert_eq!(
        board.take_log(),
        [Open, Read(RAM, 1), Read(RAM, 2), Close, Teardown]
    );
}

#[test]
fn losing_the_probe_in_a_block_closes_the_session_without_retries() {
    let mut bench = Bench::new(&[("a", u32_at(0)), ("b", u32_at(1))]);
    bench.clock_ms(10_010);
    let mut watches = ["a", "b"].map(|name| bench.watch(name, 4));
    let reply = bench.submit("a");
    bench.board.edit(|bus| bus.lost = true);
    assert_eq!(bench.turn().unwrap(), [Read(RAM, 2)]);
    assert_eq!(bench.turn(), None);
    for watch in &mut watches {
        assert_eq!(watch.poll(), Err(disconnected()));
        assert_eq!(watch.poll(), Ok(None));
    }
    assert!(reply.recv().is_err());
    assert!(bench.session.shared.check_open().is_err());
}
