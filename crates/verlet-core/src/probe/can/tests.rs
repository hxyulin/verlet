//! The observer here is the firmware's own writer. A test runs it between
//! two transfers, so each race happens at a known point.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use verlet_firmware::can::{CanObserver, Fd, Frame, Id};

use super::*;
use crate::owner::SessionOwner;
use crate::probe::{MemoryDevice, MemorySignal, ProbeLayout};
use crate::{Identity, MemoryRead, MemoryType, Value};

const RAM: u64 = 0x2400_0000;
const SIGNAL: u64 = 0x2400_0040;
const RING: u64 = 0x2400_1000;
const BUILD: [u8; 20] = [51; 20];

/// Target RAM with one observer. `between` runs before each transfer and
/// gets the number of transfers before it.
struct Board<'a> {
    words: &'a [AtomicU32],
    boot: u32,
    pulse: u32,
    reads: Vec<(u64, usize)>,
    between: Box<dyn FnMut(usize) + Send + 'a>,
    fail: Option<usize>,
}

impl<'a> Board<'a> {
    fn new<const N: usize, const P: usize>(observer: &'a CanObserver<N, P>) -> Self {
        Self {
            words: observer.simulated_words(),
            boot: 1,
            pulse: 0,
            reads: vec![],
            between: Box::new(|_| {}),
            fail: None,
        }
    }

    /// Transfers since the last call, relative to the observer.
    fn take_reads(&mut self) -> Vec<(u64, usize)> {
        let reads = std::mem::take(&mut self.reads);
        reads
            .into_iter()
            .map(|(address, words)| ((address - RING) / 4, words))
            .collect()
    }
}

impl MemoryDevice for Board<'_> {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(self))
    }
}

impl Memory for &mut Board<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        if address == RAM {
            self.pulse += 1;
            words.fill(u32::from_le_bytes([51; 4]));
            words[0] = verlet_firmware::swd::wire::IDENTITY_MAGIC;
            words[1..4].copy_from_slice(&[self.pulse, self.boot, 0]);
            return Ok(());
        }
        if address == SIGNAL {
            words[0] = 42;
            return Ok(());
        }
        let index = self.reads.len();
        (self.between)(index);
        self.reads.push((address, words.len()));
        if self.fail == Some(index) {
            return Err(SourceError::Gap("bus".into()));
        }
        let first = ((address - RING) / 4) as usize;
        for (to, from) in words.iter_mut().zip(&self.words[first..]) {
            *to = from.load(Relaxed);
        }
        Ok(())
    }

    fn write(&mut self, address: u64, _: &Value) -> Result<(), SourceError> {
        panic!("a write to {address:#x}");
    }
}

fn observers(identity: Option<Identity>, capacity: u32, payload: u32, address: u64) -> Observers {
    let observer = Observer {
        id: "bus".parse().unwrap(),
        instance: None,
        capacity,
        payload,
        address,
    };
    Observers::new(identity, vec![observer], vec![])
}

fn signal() -> MemorySignal {
    MemorySignal {
        id: "gain".parse().unwrap(),
        read: MemoryRead::at(SIGNAL, MemoryType::U32),
        unit: None,
        max_rate_hz: Some(100),
    }
}

fn layout(observers: Observers, signals: Vec<MemorySignal>) -> Result<ProbeLayout, Error> {
    ProbeMemory::new("STM32H723VG")
        .unwrap()
        .with_can(observers)
        .layout("board".parse().unwrap(), signals)
}

/// One reader's view of a stream, without a worker thread.
struct Reader {
    owner: SessionOwner,
    streams: CanStreams,
    cursor: Option<u64>,
}

impl Reader {
    fn new<const N: usize, const P: usize>(_: &CanObserver<N, P>) -> Self {
        let observers = observers(None, N as u32, P as u32, RING);
        Self {
            owner: layout(observers, vec![]).unwrap().into_owner(),
            streams: CanStreams::default(),
            cursor: None,
        }
    }

    fn try_read(&mut self, mut board: &mut Board<'_>, limit: usize) -> Result<Batch, SourceError> {
        let session = &self.owner.session;
        let batch = self
            .streams
            .read(session, &mut board, 0, self.cursor, limit)?;
        self.cursor = Some(batch.next());
        Ok(batch)
    }

    fn read(&mut self, board: &mut Board<'_>) -> Batch {
        self.try_read(board, MAX_BATCH_EVENTS).unwrap()
    }

    fn stats(&mut self, mut board: &mut Board<'_>) -> Result<Stats, SourceError> {
        self.streams.stats(&self.owner.session, &mut board, 0)
    }
}

fn record<const N: usize, const P: usize>(
    observer: &CanObserver<N, P>,
    numbers: std::ops::Range<u64>,
) {
    for n in numbers {
        let data = [n as u8; 8];
        let frame = Frame::classic(Id::Standard(n as u16 & 0x7ff), &data).unwrap();
        observer.record(1000 + n, &frame);
    }
}

/// Sequences of the frames, checked against what `record` wrote.
fn sequences(batch: &Batch) -> Vec<u64> {
    let frames = batch.events.iter().filter_map(|event| match event {
        Event::Frame(frame) => Some(frame),
        _ => None,
    });
    frames
        .map(|frame| {
            let n = frame.time_us() - 1000;
            assert_eq!(frame.id().raw(), n as u32 & 0x7ff);
            assert!(frame.data().iter().all(|&b| b == n as u8), "{frame:?}");
            frame.sequence()
        })
        .collect()
}

fn lost(first: u64, count: u64, cause: LossCause) -> Event {
    Event::Lost {
        first,
        count,
        cause,
    }
}

#[test]
fn a_copy_wraps_and_reads_only_new_slots() {
    let bus = CanObserver::<8, 8>::new();
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    let empty = reader.read(&mut board);
    assert_eq!((empty.events.len(), empty.more), (0, false));
    assert_eq!((empty.stats.frames, empty.stats.last_us), (0, None));
    assert!(empty.stats.coherent);
    // The header, and its guard once more.
    assert_eq!(board.take_reads(), [(0, 16), (3, 1)]);

    record(&bus, 0..6);
    assert_eq!(sequences(&reader.read(&mut board)), [0, 1, 2, 3, 4, 5]);
    record(&bus, 6..10);
    board.take_reads();
    let batch = reader.read(&mut board);
    assert_eq!(sequences(&batch), [6, 7, 8, 9]);
    assert_eq!(batch.position, 6);
    assert_eq!(
        board.take_reads(),
        [(0, 16), (3, 1), (16 + 6 * 7, 2 * 7), (16, 2 * 7), (4, 2)]
    );
    // Slots were replaced, but only after this reader had them.
    assert_eq!((batch.stats.overwrites, batch.missed), (2, 0));
    assert_eq!(batch.stats.last_us, Some(1009));
}

#[test]
fn a_first_read_starts_at_the_oldest_retained_frame_without_a_loss() {
    let bus = CanObserver::<8, 8>::new();
    let mut board = Board::new(&bus);
    record(&bus, 0..100);
    let mut reader = Reader::new(&bus);
    let batch = reader.read(&mut board);
    assert_eq!(sequences(&batch), (92..100).collect::<Vec<_>>());
    assert_eq!(batch.events.len(), 8);
    assert_eq!((batch.position, batch.missed), (0, 0));
}

#[test]
fn a_slow_reader_sees_exactly_what_the_ring_replaced() {
    let bus = CanObserver::<4, 0>::new();
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    record(&bus, 0..2);
    reader.read(&mut board);
    record(&bus, 2..9);
    let batch = reader.read(&mut board);
    assert_eq!(batch.events[0], lost(2, 3, LossCause::Overwritten));
    assert_eq!(sequences(&batch), [5, 6, 7, 8]);
}

#[test]
fn frames_replaced_during_the_copy_are_lost_and_never_torn() {
    // For every point of the turn and every burst, a frame is either whole
    // or reported. `sequences` checks each payload.
    for at in 0..6 {
        for burst in 1..12 {
            let bus = CanObserver::<4, 8>::new();
            record(&bus, 0..6);
            let mut board = Board::new(&bus);
            let mut reader = Reader::new(&bus);
            assert_eq!(sequences(&reader.read(&mut board)), [2, 3, 4, 5]);
            record(&bus, 6..10);
            board.take_reads();
            board.between = Box::new(|read| {
                if read == at {
                    record(&bus, 10..10 + burst);
                }
            });
            let mut batch = reader.read(&mut board);
            let mut events = batch.events.clone();
            while batch.more {
                batch = reader.read(&mut board);
                events.extend(batch.events.clone());
            }
            let mut next = 6;
            for event in &events {
                let (first, count) = match event {
                    Event::Frame(frame) => (frame.sequence(), 1),
                    Event::Lost {
                        first,
                        count,
                        cause: LossCause::Overwritten,
                    } => (*first, *count),
                    other => panic!("{other:?} after {burst} frames at {at}"),
                };
                assert_eq!(first, next, "{burst} frames at {at}");
                next += count;
            }
            // A burst after the last count is found by the next read.
            let end = if at < board.reads.len() {
                10 + burst
            } else {
                10
            };
            assert!(next == end || next == 10, "{next} of {end}");
            sequences(&Batch { events, ..batch });
        }
    }
}

#[test]
fn a_slot_under_construction_is_not_trusted() {
    let bus = CanObserver::<4, 8>::new();
    record(&bus, 0..4);
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    let words = bus.simulated_words();
    // Frame 4 has started on slot 0 and is not counted yet.
    board.between = Box::new(|read| {
        if read == 2 {
            words[16 + wire::SLOT_GUARD].store(9, Relaxed);
            words[16 + wire::ID].store(0x7f, Relaxed);
        }
    });
    let batch = reader.read(&mut board);
    // The first capture reports no loss for frames that were on their way out.
    assert_eq!(sequences(&batch), [1, 2, 3]);
    assert_eq!(batch.events.len(), 3);
}

#[test]
fn a_reader_that_cannot_keep_up_still_makes_progress() {
    let bus = CanObserver::<64, 8>::new();
    record(&bus, 0..64);
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    reader.read(&mut board);
    let (bus, mut sent) = (&bus, 64);
    // More frames pass during each transfer than one turn can copy.
    board.between = Box::new(move |_| {
        record(bus, sent..sent + 9);
        sent += 9;
    });
    let (mut frames, mut next, mut turns) = (0, None, 0);
    while turns < 40 {
        turns += 1;
        for event in reader.read(&mut board).events {
            let (first, count) = match event {
                Event::Frame(frame) => {
                    frames += 1;
                    (frame.sequence(), 1)
                }
                Event::Lost { first, count, .. } => (first, count),
                Event::Restarted => panic!("no restart"),
            };
            assert_eq!(first, next.unwrap_or(first), "no hole and no overlap");
            next = Some(first + count);
        }
        board.reads.clear();
    }
    assert!(frames > 100, "only {frames} frames in {turns} turns");
}

#[test]
fn a_busy_header_yields_bracketed_counters() {
    let bus = CanObserver::<0, 0>::new();
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    // Every guard check meets another frame.
    board.between = Box::new(|_| record(&bus, 0..1));
    let stats = reader.stats(&mut board).unwrap();
    assert!(!stats.coherent && stats.frames >= 3, "{stats:?}");
    assert!(board.reads.len() <= 2 * ATTEMPTS);

    // A 64-bit counter that carries between its halves is never published.
    let words = bus.simulated_words();
    words[wire::RX_LO].store(u32::MAX, Relaxed);
    board.reads.clear();
    board.between = Box::new(|read| {
        // Read 0 sees the low word before the carry and the high word after.
        if read == 0 {
            words[wire::RX_HI].store(1, Relaxed);
        } else {
            words[wire::RX_LO].store(read as u32, Relaxed);
        }
        words[wire::GUARD].fetch_add(2, Relaxed);
    });
    let stats = reader.stats(&mut board).unwrap();
    assert_eq!(stats.frames >> 32, 1);
    assert!(stats.frames < (1 << 32) + 10, "{stats:?}");
}

#[test]
fn a_writer_stopped_inside_an_update_is_a_gap_and_not_a_restart() {
    let bus = CanObserver::<4, 8>::new();
    record(&bus, 0..2);
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    reader.read(&mut board);
    let guard = &bus.simulated_words()[wire::GUARD];
    guard.fetch_add(1, Relaxed);
    let error = reader.try_read(&mut board, 1).unwrap_err();
    assert!(matches!(error, SourceError::Gap(_)), "{error}");
    guard.fetch_add(1, Relaxed);
    record(&bus, 2..3);
    let batch = reader.read(&mut board);
    assert_eq!(sequences(&batch), [2]);
    assert_eq!(batch.stats.restarts, 0);
}

#[test]
fn a_header_of_another_layout_is_refused() {
    let bus = CanObserver::<4, 8>::new();
    let words = bus.simulated_words();
    for (word, value) in [
        (wire::MAGIC_WORD, 0),
        (wire::CAPACITY, 8),
        (wire::CAPACITY, u32::MAX),
        (wire::PAYLOAD, 64),
        (14, 1),
        (15, 1),
    ] {
        let good = words[word].swap(value, Relaxed);
        let mut board = Board::new(&bus);
        let mut reader = Reader::new(&bus);
        assert!(reader.stats(&mut board).is_err(), "word {word}");
        assert!(reader.try_read(&mut board, 1).is_err(), "word {word}");
        assert_eq!(board.take_reads(), [(0, 16), (0, 16)]);
        words[word].store(good, Relaxed);
        // It was never usable before, so this is no restart.
        assert_eq!(reader.read(&mut board).stats.restarts, 0);
    }
}

#[test]
fn invalid_slots_are_reported_and_leave_their_neighbours() {
    for (word, value) in [
        (wire::SLOT_GUARD, 0),
        (wire::ID, 0x800),
        (wire::FLAGS, 1 << 31),
        (wire::FLAGS, wire::FD | wire::RTR),
    ] {
        let bus = CanObserver::<4, 8>::new();
        record(&bus, 0..3);
        bus.simulated_words()[16 + 7 + word].store(value, Relaxed);
        let batch = Reader::new(&bus).read(&mut Board::new(&bus));
        assert_eq!(sequences(&batch), [0, 2]);
        assert_eq!(batch.events[1], lost(1, 1, LossCause::Invalid));
    }
}

#[test]
fn stored_bytes_are_never_extended() {
    fn capture<const P: usize>(id: Id, data: &[u8], bits: Fd) -> CapturedFrame {
        let bus = CanObserver::<1, P>::new();
        bus.record(7, &Frame::fd(id, data, bits).unwrap());
        let batch = Reader::new(&bus).read(&mut Board::new(&bus));
        let [Event::Frame(frame)] = batch.events[..] else {
            panic!("{batch:?}")
        };
        frame
    }
    let data: [u8; 64] = std::array::from_fn(|i| i as u8);
    let known = Fd {
        brs: true,
        esi: Some(false),
    };
    let id = Id::Extended(0x1234_5678);
    let full = capture::<64>(id, &data[..48], known);
    assert_eq!((full.data(), full.len()), (&data[..48], 48));
    assert!(full.is_complete() && full.id().is_extended());
    assert_eq!(full.frame().unwrap().data(), &data[..48]);
    let cut = capture::<8>(id, &data[..48], known);
    assert_eq!((cut.data(), cut.len()), (&data[..8], 48));
    assert!(!cut.is_complete() && cut.frame().is_none());
    let none = capture::<0>(id, &data[..48], known);
    assert_eq!((none.data(), none.len()), (&[][..], 48));
    // The payload is whole, but one bit of the frame is unknown.
    let unknown = capture::<64>(id, &data[..12], Fd::default());
    assert!(unknown.is_complete() && unknown.frame().is_none());
}

#[test]
fn counters_alone_have_no_frames_and_no_losses() {
    let bus = CanObserver::<0, 0>::new();
    record(&bus, 0..5);
    bus.report_error();
    bus.report_fifo_loss();
    bus.report_fifo_loss();
    bus.report_queue_drops(7);
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    let batch = reader.read(&mut board);
    assert!(batch.events.is_empty() && !batch.more);
    let stats = batch.stats;
    assert_eq!((stats.frames, stats.bytes), (5, 40));
    assert_eq!((stats.errors, stats.fifo_losses), (1, 2));
    assert_eq!((stats.queue_drops, stats.overwrites), (7, 0));
    assert_eq!(board.take_reads(), [(0, 16), (3, 1)]);
}

#[test]
fn readers_share_a_history_that_stays_bounded() {
    let bus = CanObserver::<64, 0>::new();
    let mut board = Board::new(&bus);
    let mut fast = Reader::new(&bus);
    record(&bus, 0..10);
    fast.read(&mut board);
    board.take_reads();
    // A second reader takes the same frames in parts, from the host alone.
    let session = &fast.owner.session;
    let first = fast
        .streams
        .read(session, &mut &mut board, 0, None, 4)
        .unwrap();
    let second = fast
        .streams
        .read(session, &mut &mut board, 0, Some(first.next()), 100)
        .unwrap();
    assert_eq!(sequences(&first), [0, 1, 2, 3]);
    assert!(first.more && !second.more);
    assert_eq!(sequences(&second), [4, 5, 6, 7, 8, 9]);
    assert_eq!(board.take_reads(), []);
    let past = fast.streams.read(session, &mut &mut board, 0, Some(11), 1);
    assert!(past.is_err());

    // Reads of the target stop at a bounded number of slots.
    record(&bus, 10..60);
    let turn = fast.read(&mut board);
    assert_eq!(turn.events.len(), TURN_WORDS / wire::SLOT_WORDS);
    assert!(turn.more);

    let mut sent = 60;
    while sent < HISTORY_EVENTS as u64 + 500 {
        fast.read(&mut board);
        fast.read(&mut board);
        record(&bus, sent..sent + 20);
        sent += 20;
    }
    while fast.read(&mut board).more {}
    let session = &fast.owner.session;
    let late = fast
        .streams
        .read(session, &mut &mut board, 0, Some(3), 2)
        .unwrap();
    let dropped = sent - HISTORY_EVENTS as u64;
    assert_eq!((late.position, late.missed), (dropped, dropped - 3));
    assert_eq!(sequences(&late), [dropped, dropped + 1]);
}

#[test]
fn the_last_frames_before_counter_wrap_are_readable() {
    let bus = CanObserver::<4, 8>::new();
    let words = bus.simulated_words();
    words[wire::RX_LO].store(u32::MAX - 4, Relaxed);
    words[wire::RX_HI].store(u32::MAX, Relaxed);
    record(&bus, 0..4);
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    let batch = reader.read(&mut board);
    assert_eq!(batch.stats.frames, u64::MAX);
    assert_eq!(
        sequences(&batch),
        (u64::MAX - 4..u64::MAX).collect::<Vec<_>>()
    );
}

#[test]
fn a_restart_starts_a_new_run_of_sequences() {
    let bus = CanObserver::<8, 8>::new();
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    record(&bus, 0..5);
    reader.read(&mut board);
    bus.init();
    record(&bus, 0..2);
    let batch = reader.read(&mut board);
    assert_eq!(batch.events[0], Event::Restarted);
    assert_eq!(sequences(&batch), [0, 1]);
    assert_eq!(batch.stats.restarts, 1);

    // The host saw the observer uninitialized, so a larger count is still
    // another run.
    let magic = &bus.simulated_words()[wire::MAGIC_WORD];
    magic.store(0, Relaxed);
    assert!(reader.try_read(&mut board, 1).is_err());
    bus.init();
    record(&bus, 0..10);
    let batch = reader.read(&mut board);
    assert_eq!(
        batch.events[..2],
        [Event::Restarted, lost(0, 2, LossCause::Overwritten)]
    );
    assert_eq!(batch.stats.restarts, 2);

    // A restart in the middle of a copy publishes nothing from it.
    record(&bus, 10..14);
    board.take_reads();
    board.between = Box::new(|read| {
        if read == 3 {
            bus.init();
        }
    });
    assert!(reader.try_read(&mut board, 8).is_err());
    board.between = Box::new(|_| {});
    record(&bus, 0..1);
    let batch = reader.read(&mut board);
    assert_eq!(batch.events[0], Event::Restarted);
    assert_eq!(sequences(&batch), [0]);
}

#[test]
fn a_failed_transfer_loses_nothing() {
    let bus = CanObserver::<8, 8>::new();
    let mut board = Board::new(&bus);
    let mut reader = Reader::new(&bus);
    record(&bus, 0..3);
    for transfer in 0..4 {
        board.reads.clear();
        board.fail = Some(transfer);
        let error = reader.try_read(&mut board, 8).unwrap_err();
        assert_eq!(error, SourceError::Gap("bus".into()), "{transfer}");
    }
    board.fail = None;
    let batch = reader.read(&mut board);
    assert_eq!(sequences(&batch), [0, 1, 2]);
    assert_eq!((batch.events.len(), batch.stats.restarts), (3, 0));
}

struct Disconnect(Session);
impl Drop for Disconnect {
    fn drop(&mut self) {
        self.0.shared.disconnect();
    }
}

#[test]
fn a_worker_serves_frames_to_clients_beside_a_watch() {
    let bus = CanObserver::<8, 8>::new();
    record(&bus, 0..5);
    let mut board = Board::new(&bus);
    let owner = layout(observers(None, 8, 8, RING), vec![signal()])
        .unwrap()
        .into_owner();
    let session = owner.enable_queue(false).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Disconnect(session.clone());
        let (id, gain) = ("bus".parse().unwrap(), "gain".parse().unwrap());
        assert_eq!(session.can().unwrap().observers().len(), 1);
        let _watch = session.watch(&gain, 100).unwrap();
        assert_eq!(session.read_can_stats(&id).unwrap().frames, 5);
        let a = session.read_can(&id, None, 256).unwrap();
        assert_eq!(sequences(&a), [0, 1, 2, 3, 4]);
        assert_eq!(session.read(&gain).unwrap().value, Value::U32(42));
        assert_eq!(session.clone().read_can(&id, Some(0), 256).unwrap(), a);
        for limit in [0, 257, usize::MAX] {
            assert!(session.read_can(&id, None, limit).is_err());
        }
        assert!(session.read_can(&id, Some(u64::MAX), 1).is_err());
        assert_eq!(
            session.read_can_stats(&gain),
            Err(Error::UnknownCapability(gain.clone()))
        );
        assert_eq!(session.read(&gain).unwrap().value, Value::U32(42));
    });
    assert!(session.read_can_stats(&"bus".parse().unwrap()).is_err());
    // Two header reads, one copy and one count, each once.
    assert_eq!(board.reads.len(), 6);
}

#[test]
fn a_changed_boot_ends_the_session_instead_of_a_silent_new_run() {
    let identity = Identity {
        address: RAM,
        build_id: BUILD,
    };
    let bus = CanObserver::<8, 8>::new();
    record(&bus, 0..5);
    let mut board = Board::new(&bus);
    // The observer alone binds the session to its image.
    let owner = layout(observers(Some(identity), 8, 8, RING), vec![])
        .unwrap()
        .into_owner();
    let session = &owner.session;
    assert!(session.firmware_status().is_some());
    let mut streams = CanStreams::default();
    let mut read = |board: &mut Board<'_>| streams.read(session, &mut &mut *board, 0, None, 9);
    assert!(matches!(read(&mut board), Err(SourceError::Gap(_))));
    let monitor = session.probe.as_ref().unwrap().monitor.as_ref().unwrap();
    monitor.attach(&mut board, &|| false).unwrap();
    assert_eq!(sequences(&read(&mut board).unwrap()).len(), 5);
    board.boot += 1;
    let mut stats = CanStreams::default();
    let result = stats.stats(session, &mut &mut board, 0);
    assert_eq!(result, Err(SourceError::Disconnected));
}

#[test]
fn observers_that_do_not_fit_the_session_leave_its_signals() {
    let kind = |layout: ProbeLayout| {
        let owner = layout.into_owner();
        let session = &owner.session;
        assert_eq!(session.capabilities().count(), 1);
        let can = session.can().unwrap();
        assert!(can.observers().is_empty());
        can.problems()[0].kind
    };
    let outside = observers(None, 8, 8, 0x0800_0000);
    assert_eq!(
        kind(layout(outside.clone(), vec![signal()]).unwrap()),
        ProblemKind::OutsideRam
    );
    // With nothing else to offer, there is no session.
    assert!(layout(outside, vec![]).is_err());
    // The identity block is outside RAM, so nothing could check the image.
    let unchecked = Identity {
        address: 0x0800_0000,
        build_id: BUILD,
    };
    assert_eq!(
        kind(layout(observers(Some(unchecked), 8, 8, RING), vec![signal()]).unwrap()),
        ProblemKind::OutsideRam
    );
}
