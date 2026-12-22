use super::*;
use crate::probe::{MemoryDevice, MemorySignal};
use crate::{MemoryRead, MemoryType};

const BASE: u64 = 0x2000_0000;
const DATA: usize = 101;
struct Board {
    ram: Vec<u8>,
    reads: Vec<(u64, usize)>,
    writes: Vec<(u64, u32)>,
    mutate: Option<usize>,
    fail_store: bool,
}

impl Board {
    fn new(size: u32, read: u32, write: u32) -> Self {
        let mut board = Self {
            ram: vec![0; 2048],
            reads: vec![],
            writes: vec![],
            mutate: None,
            fail_store: false,
        };
        board.ram[..10].copy_from_slice(b"SEGGER RTT");
        board.word(16, 1);
        board.word(28, (BASE as usize + DATA) as u32);
        board.word(32, size);
        board.word(36, write);
        board.word(40, read);
        board
    }

    fn word(&mut self, offset: usize, value: u32) {
        self.ram[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl MemoryDevice for Board {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(&mut *self))
    }
}

impl Memory for &mut Board {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        assert!(address.is_multiple_of(4));
        self.reads.push((address, words.len()));
        let offset = (address - BASE) as usize;
        for (i, word) in words.iter_mut().enumerate() {
            let start = offset + i * 4;
            *word = u32::from_le_bytes(self.ram[start..start + 4].try_into().unwrap());
        }
        if offset >= (DATA & !3)
            && let Some(index) = self.mutate.take()
        {
            self.ram[index] ^= 1;
        }
        Ok(())
    }

    fn write(&mut self, address: u64, value: &Value) -> Result<(), SourceError> {
        let Value::U32(word) = *value else {
            panic!("only word stores")
        };
        self.writes.push((address, word));
        if self.fail_store {
            return Err(SourceError::Failed("flush".into()));
        }
        self.word((address - BASE) as usize, word);
        Ok(())
    }
}

fn memory() -> ProbeMemory {
    ProbeMemory::new("STM32H723VG").unwrap()
}

fn layout() -> crate::probe::ProbeLayout {
    memory()
        .with_rtt(BASE)
        .unwrap()
        .layout(
            "board".parse().unwrap(),
            vec![MemorySignal {
                id: "gain".parse().unwrap(),
                read: MemoryRead::at(BASE + 96, MemoryType::U32),
                unit: None,
                max_rate_hz: Some(100),
            }],
        )
        .unwrap()
}

struct Disconnect(Session);
impl Drop for Disconnect {
    fn drop(&mut self) {
        self.0.shared.disconnect();
    }
}

#[test]
fn worker_shares_a_wrapping_ring_and_keeps_serving_signals() {
    let mut board = Board::new(8, 6, 5);
    board.ram[DATA..DATA + 8].copy_from_slice(b"llo!!-he");
    board.word(96, 42);
    let owner = layout().into_owner();
    let session = owner.enable_queue(false).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let _stop = Disconnect(session.clone());
        let gain = "gain".parse().unwrap();
        let _watch = session.watch(&gain, 100).unwrap();
        let a = session.read_rtt(0, 0).unwrap();
        assert_eq!(a.bytes, b"hello!!");
        assert_eq!(session.read(&gain).unwrap().value, Value::U32(42));
        assert_eq!(session.clone().read_rtt(0, 0).unwrap(), a);
        assert_eq!(session.read_rtt(0, 2).unwrap().bytes, b"llo!!");
        assert!(session.read_rtt(0, 7).unwrap().bytes.is_empty());
        assert!(session.read_rtt(0, 8).is_err());
        assert!(session.read_rtt(1, 0).is_err());
        assert_eq!(session.read(&gain).unwrap().value, Value::U32(42));
    });
    assert_eq!(board.writes, [(BASE + 40, 5)]);
}

#[test]
fn a_turn_is_bounded_and_lag_is_visible_without_rereading_the_target() {
    let owner = layout().into_owner();
    let mut streams = RttStreams::default();
    let mut board = Board::new(1024, 0, 800);
    for i in 0..1024 {
        board.ram[DATA + i] = i as u8;
    }
    let read = |s: &mut RttStreams, mut b: &mut Board, cursor| {
        s.read(&owner.session, &mut b, 0, cursor).unwrap()
    };
    let first = read(&mut streams, &mut board, 0);
    assert_eq!(first.bytes, board.ram[DATA..DATA + TURN]);
    assert_eq!(board.reads, [(BASE, 12), (BASE + 100, 129), (BASE, 12)]);
    assert_eq!(board.writes, [(BASE + 40, TURN as u32)]);
    for i in 1..=HISTORY / TURN {
        board.word(36, ((i * TURN + 800) % 1024) as u32);
        assert_eq!(
            read(&mut streams, &mut board, (i * TURN) as u64)
                .bytes
                .len(),
            TURN
        );
    }
    let reads = board.reads.len();
    assert_eq!(read(&mut streams, &mut board, 0).offset, TURN as u64);
    assert_eq!(board.reads.len(), reads);
}

#[test]
fn channel_selection_never_advances_another_descriptor() {
    let owner = layout().into_owner();
    let mut board = Board::new(12, 1, 2);
    board.word(16, 2);
    board.ram.copy_within(24..48, 48);
    board.word(28, 0);
    board.ram[DATA + 1] = 0xff;
    let chunk = RttStreams::default()
        .read(&owner.session, &mut &mut board, 1, 0)
        .unwrap();
    assert_eq!(chunk.bytes, [0xff]);
    assert_eq!(board.writes, [(BASE + 64, 2)]);
}

#[test]
fn invalid_descriptors_and_changes_during_copy_never_advance_the_cursor() {
    for base in [BASE + 1, 0x0800_0000, 0x2001_fff0, u64::MAX - 3] {
        assert!(memory().with_rtt(base).is_err());
    }
    let owner = layout().into_owner();
    for (field, bad) in [
        (0, 0),
        (16, 0),
        (16, 33),
        (20, u32::MAX),
        (28, 0x0800_0000),
        (28, BASE as u32 + 24),
        (28, u32::MAX),
        (32, 1),
        (32, u32::MAX),
        (36, 8),
        (40, 8),
        (44, 3),
    ] {
        let mut board = Board::new(8, 0, 3);
        board.word(field, bad);
        assert!(
            RttStreams::default()
                .read(&owner.session, &mut &mut board, 0, 0)
                .is_err()
        );
        assert!(board.writes.is_empty());
        assert_eq!(board.reads, [(BASE, 12)]);
    }
    for field in [0, 16, 24, 28, 32, 36, 40, 44] {
        let mut board = Board::new(8, 0, 3);
        board.mutate = Some(field);
        assert!(
            RttStreams::default()
                .read(&owner.session, &mut &mut board, 0, 0)
                .is_err()
        );
        assert!(board.writes.is_empty());
    }
}

#[test]
fn a_failed_cursor_store_is_never_retried_and_changed_descriptors_stop() {
    let owner = layout().into_owner();
    let mut board = Board::new(8, 0, 3);
    let mut streams = RttStreams::default();
    board.fail_store = true;
    assert!(streams.read(&owner.session, &mut &mut board, 0, 0).is_err());
    board.fail_store = false;
    assert!(streams.read(&owner.session, &mut &mut board, 0, 0).is_err());
    assert_eq!(board.writes.len(), 1);
    let mut streams = RttStreams::default();
    streams.read(&owner.session, &mut &mut board, 0, 0).unwrap();
    board.word(40, 0);
    assert!(streams.read(&owner.session, &mut &mut board, 0, 3).is_err());
    assert_eq!(board.writes.len(), 2);
}

fn access(session: &Session) -> crate::RttAccess {
    let map = session.capability_map();
    assert!(map.capabilities.eq(session.discovery()));
    match map.actions.as_slice() {
        [crate::SessionAction::ReadRttUp(rtt)] => rtt.clone(),
        other => panic!("expected the RTT action alone, got {other:?}"),
    }
}

#[test]
fn the_map_reports_what_each_read_observed_and_reads_nothing_itself() {
    use crate::ActionReason::*;

    let owner = layout().into_owner();
    let session = &owner.session;
    let mut streams = RttStreams::default();
    let mut board = Board::new(8, 0, 3);
    // Two up channels. The second descriptor is still zero, as during boot.
    board.word(16, 2);
    assert_eq!(access(session), crate::RttAccess::unchecked());

    // A missing signature can be the firmware starting. It proves nothing.
    board.ram[0] = 0;
    assert!(streams.read(session, &mut &mut board, 0, 0).is_err());
    assert_eq!(access(session), crate::RttAccess::unchecked());
    board.ram[0] = b'S';

    // An unusable descriptor leaves its channel unchecked. The header it
    // came with was valid.
    assert!(streams.read(session, &mut &mut board, 1, 0).is_err());
    let seen = access(session);
    assert_eq!(seen.up_count(), Some(2));
    assert_eq!(seen.channel_reason(1), Some(ChannelUnchecked));
    assert_eq!(seen.channels().count(), 0);

    // Validating channel 0 says nothing about channel 1.
    assert_eq!(
        streams
            .read(session, &mut &mut board, 0, 0)
            .unwrap()
            .bytes
            .len(),
        3
    );
    let seen = access(session);
    assert_eq!(seen.channel_reason(0), None);
    assert_eq!(seen.channel_reason(1), Some(ChannelUnchecked));
    assert_eq!(seen.reason(), Some(ChannelUnchecked));
    assert_eq!(seen.channels().collect::<Vec<_>>(), [0]);

    // A confirmed selection beyond the count is unsupported, and the
    // attempt changes no other observation.
    assert!(streams.read(session, &mut &mut board, 2, 0).is_err());
    assert_eq!(access(session), seen);
    assert_eq!(seen.channel_reason(2), Some(ChannelOutOfRange));

    // Discovery sends nothing and stores nothing, however often it runs.
    let (reads, writes) = (board.reads.clone(), board.writes.clone());
    for _ in 0..3 {
        assert_eq!(access(session), seen);
        assert_eq!(access(&session.clone()), seen);
    }
    assert_eq!((&board.reads, &board.writes), (&reads, &writes));
    // The reader's cursor did not move: its next read is at the tail.
    assert!(
        streams
            .read(session, &mut &mut board, 0, 3)
            .unwrap()
            .bytes
            .is_empty()
    );

    // The last observation wins. A descriptor that changed is unchecked again.
    board.word(40, 0);
    assert!(streams.read(session, &mut &mut board, 0, 3).is_err());
    assert_eq!(access(session).channel_reason(0), Some(ChannelUnchecked));
    assert_eq!(access(session).up_count(), Some(2));

    // A new attachment at the same address starts without observations.
    assert_eq!(
        access(&layout().into_owner().session),
        crate::RttAccess::unchecked()
    );
}

#[test]
fn an_uncertain_store_blocks_its_channel_alone_until_reattachment() {
    use crate::ActionReason::*;

    let owner = layout().into_owner();
    let session = &owner.session;
    let mut streams = RttStreams::default();
    let mut board = Board::new(12, 1, 2);
    board.word(16, 2);
    board.ram.copy_within(24..48, 48);
    board.fail_store = true;
    assert!(streams.read(session, &mut &mut board, 0, 0).is_err());
    board.fail_store = false;
    assert!(streams.read(session, &mut &mut board, 1, 0).is_ok());
    for _ in 0..2 {
        let seen = access(session);
        assert_eq!(seen.channel_reason(0), Some(CursorUncertain));
        assert!(matches!(
            seen.channel_availability(0),
            crate::Availability::Blocked(hint) if hint.contains("Reattach")
        ));
        assert_eq!(seen.channel_reason(1), None);
        assert_eq!(seen.blocked().collect::<Vec<_>>(), [0]);
        assert_eq!(seen.validated().collect::<Vec<_>>(), [1]);
        // The refusal repeats without another store.
        assert!(streams.read(session, &mut &mut board, 0, 0).is_err());
    }
    assert_eq!(board.writes.len(), 2);

    // Losing the control block on a different channel invalidates the old
    // descriptor, but does not make a failed store safe to retry.
    board.ram[0] = 0;
    assert!(streams.read(session, &mut &mut board, 2, 0).is_err());
    let seen = access(session);
    assert_eq!(seen.up_count(), None);
    assert_eq!(seen.channel_reason(1), Some(ChannelUnchecked));
    assert_eq!(seen.channel_reason(0), Some(CursorUncertain));
}

#[test]
fn two_readers_share_observations_and_a_closed_attachment_keeps_none() {
    use crate::ActionReason::*;

    let mut board = Board::new(8, 6, 5);
    board.ram[DATA..DATA + 8].copy_from_slice(b"llo!!-he");
    let owner = layout().into_owner();
    let session = owner.enable_queue(false).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| owner.run_probe(&mut board));
        let stop = Disconnect(session.clone());
        let other = session.clone();
        assert_eq!(access(&other), crate::RttAccess::unchecked());
        let first = session.read_rtt(0, 0).unwrap();
        // The second reader gets the shared history from its own cursor.
        assert_eq!(other.read_rtt(0, 0).unwrap(), first);
        assert_eq!(other.read_rtt(0, 2).unwrap().bytes, b"llo!!");
        let seen = access(&other);
        assert_eq!(seen, access(&session));
        assert_eq!(seen.up_count(), Some(1));
        assert_eq!(seen.channel_reason(0), None);
        assert_eq!(seen.availability(), crate::Availability::Available);
        // The host limit is separate from the firmware's count.
        assert!(session.read_rtt(32, 0).is_err());
        assert_eq!(access(&other), seen);

        drop(stop);
        // A stale handle sees the route closed, with nothing left to offer.
        let closed = access(&other);
        assert_eq!(closed.reason(), Some(SessionClosed));
        assert_eq!(closed.channel_reason(0), Some(SessionClosed));
        assert_eq!((closed.up_count(), closed.channels().count()), (None, 0));
    });
    assert_eq!(board.writes, [(BASE + 40, 5)]);
}

#[test]
fn a_probe_opened_without_rtt_says_so_and_stays_that_way() {
    let layout = memory()
        .layout(
            "board".parse().unwrap(),
            vec![MemorySignal {
                id: "gain".parse().unwrap(),
                read: MemoryRead::at(BASE + 96, MemoryType::U32),
                unit: None,
                max_rate_hz: None,
            }],
        )
        .unwrap();
    let owner = layout.into_owner();
    let off = access(&owner.session);
    assert_eq!(off, crate::RttAccess::disabled());
    assert_eq!(off.reason(), Some(crate::ActionReason::RttDisabled));
    assert!(owner.session.read_rtt(0, 0).is_err());
    assert_eq!(access(&owner.session), off);
}
