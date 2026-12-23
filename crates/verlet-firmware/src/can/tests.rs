use super::{wire::*, *};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Acquire};
use std::{thread, vec, vec::Vec};

const DATA: [u8; 64] = {
    let mut bytes = [0; 64];
    let mut i = 0;
    while i < 64 {
        bytes[i] = i as u8 + 1;
        i += 1;
    }
    bytes
};

fn words<const N: usize, const B: usize>(observer: &CanObserver<N, B>) -> Vec<u32> {
    let words = observer.simulated_words();
    words.iter().map(|word| word.load(Relaxed)).collect()
}

fn slot<const N: usize, const B: usize>(observer: &CanObserver<N, B>, index: usize) -> Vec<u32> {
    let stride = SLOT_WORDS + B / 4;
    words(observer)[HEADER_WORDS + index * stride..][..stride].to_vec()
}

fn standard(data: &[u8]) -> Frame<'_> {
    Frame::classic(Id::Standard(0x201), data).unwrap()
}

/// Starts an observer as if it had already received `sequence` frames.
fn aged<const N: usize, const B: usize>(sequence: u64) -> CanObserver<N, B> {
    let observer = CanObserver::new();
    let words = observer.simulated_words();
    words[RX_LO].store(sequence as u32, Relaxed);
    words[RX_HI].store((sequence >> 32) as u32, Relaxed);
    observer
}

#[test]
fn a_new_observer_has_the_agreed_layout() {
    assert_eq!(MAGIC, 0x314e_4356);
    let observer = CanObserver::<4, 8>::new();
    let mut expected = vec![0; 16 + 4 * 7];
    expected[..3].copy_from_slice(&[MAGIC, 4, 8]);
    assert_eq!(words(&observer), expected);

    assert_eq!(size_of::<CanObserver<0, 0>>(), 64);
    assert_eq!(size_of::<CanObserver<64, 0>>(), 64 + 64 * 20);
    assert_eq!(size_of::<CanObserver<64, 8>>(), 64 + 64 * 28);
    assert_eq!(size_of::<CanObserver<16, 64>>(), 64 + 16 * 84);
    assert_eq!(size_of::<CanObserver<MAX_CAPACITY, 64>>(), 64 + 4096 * 84);
    assert_eq!(align_of::<CanObserver<1, 64>>(), 4);
}

/// Every word written out, so that a change of the format cannot pass.
#[test]
fn known_frames_give_known_words() {
    let observer = CanObserver::<2, 8>::new();
    observer.record(0x1_0000_0002, &standard(&[0x11, 0x22, 0x33, 0x44, 0x55]));
    let remote = Frame::remote(Id::Extended(0x1234_5678), 6).unwrap();
    observer.record(0x3_0000_0004, &remote);
    observer.report_error();
    observer.report_fifo_loss();
    observer.report_fifo_loss();
    observer.report_queue_drops(7);
    assert_eq!(
        words(&observer),
        [
            0x314e_4356,
            2,
            8,
            12, // magic, capacity, payload, guard
            2,
            0,
            5,
            0, // frames, bytes
            1,
            2,
            7, // errors, FIFO loss, queue drops
            4,
            3,
            0, // last time, wraps
            0,
            0, // reserved
            2,
            2,
            1,
            0x201,
            5,
            0x4433_2211,
            0x0000_0055, // the data frame
            4,
            4,
            3,
            0x1234_5678,
            0x36,
            0,
            0, // the remote frame
        ]
    );
}

#[test]
fn flags_tell_the_formats_apart() {
    let flags = |frame: Result<Frame<'_>, _>| frame.unwrap().flags;
    let (std, ext) = (Id::Standard(0x7ff), Id::Extended(0x1fff_ffff));
    let bits = |brs, esi| Fd { brs, esi };
    assert_eq!(flags(Frame::classic(std, &[])), 0);
    assert_eq!(flags(Frame::classic(ext, &DATA[..8])), EXTENDED | 8);
    assert_eq!(flags(Frame::remote(std, 15)), RTR | 15);
    // A short FD frame is not a classic frame, and an unknown ESI is not zero.
    assert_eq!(flags(Frame::fd(std, &DATA[..8], Fd::default())), FD | 8);
    assert_eq!(
        flags(Frame::fd(std, &[], bits(true, Some(false)))),
        FD | BRS | ESI_KNOWN
    );
    assert_eq!(
        flags(Frame::fd(ext, &DATA, bits(false, Some(true)))),
        FD | EXTENDED | ESI | ESI_KNOWN | 15
    );
    // The same number means different frames in the two identifier formats.
    let low = Frame::classic(Id::Extended(0x201), &[]).unwrap();
    assert_eq!((low.id, low.flags), (0x201, EXTENDED));
}

#[test]
fn only_lengths_with_a_dlc_make_a_frame() {
    let id = Id::Standard(1);
    let table = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];
    let long = [0; 80];
    for len in 0..=80 {
        let data = &long[..len];
        let dlc = table.iter().position(|&n| n == len);
        let fd = Frame::fd(id, data, Fd::default()).map(|f| f.flags & DLC_MASK);
        assert_eq!(fd, dlc.map(|n| n as u32).ok_or(FrameError::Length), "{len}");
        let classic = Frame::classic(id, data).map(|f| f.flags);
        let expected = (len <= 8).then_some(len as u32).ok_or(FrameError::Length);
        assert_eq!(classic, expected, "{len}");
    }
}

#[test]
fn an_invalid_frame_cannot_reach_an_observer() {
    let id = Id::Standard(1);
    assert_eq!(
        Frame::classic(Id::Standard(0x800), &[]),
        Err(FrameError::Id)
    );
    assert_eq!(Frame::remote(Id::Extended(1 << 29), 0), Err(FrameError::Id));
    let bits = Fd::default();
    assert_eq!(
        Frame::fd(Id::Standard(u16::MAX), &[], bits),
        Err(FrameError::Id)
    );
    assert_eq!(Frame::remote(id, 16), Err(FrameError::Dlc));
}

#[test]
fn a_raw_dlc_must_fit_the_frame() {
    let id = Id::Standard(1);
    let full = standard(&DATA[..8]);
    // Nine to fifteen still mean eight bytes in a classic frame.
    for dlc in 8..=15 {
        let frame = full.with_dlc(dlc).unwrap();
        assert_eq!((frame.flags, frame.data.len()), (u32::from(dlc), 8));
    }
    let fd = Frame::fd(id, &DATA[..12], Fd::default()).unwrap();
    assert_eq!(fd.with_dlc(9), Ok(fd));
    for (frame, dlc) in [
        (full, 7),
        (full, 16),
        (standard(&[1]), 9),
        (fd, 10),
        (Frame::fd(id, &DATA[..8], Fd::default()).unwrap(), 9),
        (Frame::remote(id, 8).unwrap(), 9),
    ] {
        assert_eq!(frame.with_dlc(dlc), Err(FrameError::Dlc), "{frame:?} {dlc}");
    }
}

#[test]
fn a_payload_keeps_its_first_bytes_and_clears_the_rest() {
    let observer = CanObserver::<1, 8>::new();
    let fd = Frame::fd(Id::Standard(1), &DATA, Fd::default()).unwrap();
    observer.record(0, &fd);
    assert_eq!(
        slot(&observer, 0),
        [2, 0, 0, 1, FD | 15, 0x0403_0201, 0x0807_0605]
    );
    // The bytes of the previous frame are gone. The length counts in full.
    observer.record(0, &standard(&[9]));
    assert_eq!(slot(&observer, 0), [4, 0, 0, 0x201, 1, 9, 0]);
    assert_eq!(words(&observer)[BYTES_LO], 65);

    let full = CanObserver::<1, 64>::new();
    full.record(0, &fd);
    let stored: Vec<u8> = slot(&full, 0)[SLOT_WORDS..]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    assert_eq!(stored, DATA);

    let header_only = CanObserver::<1, 0>::new();
    header_only.record(0, &fd);
    assert_eq!(slot(&header_only, 0), [2, 0, 0, 1, FD | 15]);
    assert_eq!(words(&header_only)[BYTES_LO], 64);
}

#[test]
fn a_full_ring_replaces_its_oldest_frame() {
    let observer = CanObserver::<4, 0>::new();
    for time in 0..4 {
        observer.record(time, &standard(&[]));
    }
    assert_eq!(words(&observer)[WRAPS], 0);
    observer.record(4, &standard(&[]));
    observer.record(5, &standard(&[]));
    let guards_and_times: Vec<_> = (0..4)
        .map(|i| (slot(&observer, i)[SLOT_GUARD], slot(&observer, i)[TIME_LO]))
        .collect();
    assert_eq!(guards_and_times, [(10, 4), (12, 5), (6, 2), (8, 3)]);
    assert_eq!((words(&observer)[RX_LO], words(&observer)[WRAPS]), (6, 2));
}

#[test]
fn statistics_need_no_ring() {
    let observer = CanObserver::<0, 0>::new();
    for time in 1..=3 {
        observer.record(time, &standard(&[1, 2]));
    }
    let mut expected = [0; HEADER_WORDS];
    expected[MAGIC_WORD] = MAGIC;
    (
        expected[GUARD],
        expected[RX_LO],
        expected[BYTES_LO],
        expected[LAST_LO],
    ) = (6, 3, 6, 3);
    assert_eq!(words(&observer), expected);
}

#[test]
fn counters_carry_and_wrap() {
    // The slot guard repeats every 2^31 frames and passes through zero.
    let observer = aged::<2, 0>((1 << 31) - 1);
    observer.record(0, &standard(&[]));
    assert_eq!(slot(&observer, 1)[SLOT_GUARD], 0);
    observer.record(0, &standard(&[]));
    assert_eq!(slot(&observer, 0)[SLOT_GUARD], 2);

    let observer = aged::<2, 0>(u64::from(u32::MAX));
    observer.simulated_words()[BYTES_LO].store(u32::MAX - 1, Relaxed);
    for (word, value) in [(GUARD, u32::MAX - 1), (WRAPS, u32::MAX), (ERRORS, u32::MAX)] {
        observer.simulated_words()[word].store(value, Relaxed);
    }
    observer.record(0, &standard(&[1, 2, 3]));
    let header = words(&observer);
    assert_eq!((header[RX_LO], header[RX_HI]), (0, 1));
    assert_eq!((header[BYTES_LO], header[BYTES_HI]), (1, 1));
    assert_eq!((header[GUARD], header[WRAPS]), (0, 0));
    assert_eq!(slot(&observer, 1)[SLOT_GUARD], 0);
    // Past 2^32 frames the low word alone would look like an empty ring.
    observer.record(0, &standard(&[]));
    assert_eq!(slot(&observer, 0)[SLOT_GUARD], 2);
    observer.report_error();
    let header = words(&observer);
    assert_eq!((header[WRAPS], header[ERRORS], header[GUARD]), (1, 0, 4));

    let observer = aged::<1, 0>(u64::MAX);
    observer.record(0, &standard(&[]));
    assert_eq!(words(&observer)[RX_LO..=RX_HI], [0, 0]);
}

#[test]
fn each_report_changes_only_its_own_counter() {
    let observer = CanObserver::<1, 0>::new();
    let changed = |report: &dyn Fn()| {
        let before = words(&observer);
        report();
        let after = words(&observer);
        (0..before.len())
            .filter(|&i| before[i] != after[i])
            .collect::<Vec<_>>()
    };
    assert_eq!(changed(&|| observer.report_error()), [GUARD, ERRORS]);
    assert_eq!(changed(&|| observer.report_fifo_loss()), [GUARD, FIFO_LOSS]);
    assert_eq!(
        changed(&|| observer.report_queue_drops(3)),
        [GUARD, QUEUE_DROPS]
    );
    assert_eq!(changed(&|| observer.report_queue_drops(0)), [0; 0]);
}

#[test]
fn init_recovers_memory_that_startup_did_not_clear() {
    let observer = CanObserver::<2, 8>::new();
    for word in observer.simulated_words() {
        word.store(0xdead_beef, Relaxed);
    }
    observer.init();
    assert_eq!(words(&observer), words(&CanObserver::<2, 8>::new()));
}

#[test]
fn a_declaration_states_what_the_host_checks() {
    crate::can::observer! {
        /// Rows take attributes and a visibility.
        pub(crate) static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
        static GIMBAL: "gimbal.can", capacity = 0, payload = 0;
    }
    CHASSIS.record(0, &standard(&[]));
    GIMBAL.report_error();
    assert_eq!(words(&CHASSIS).len(), 16 + 64 * 7);
    assert_eq!(
        crate::__can_record!("chassis.can", [FDCAN1], 0x40, 8),
        "{\"domain\":\"can\",\"v\":1,\"id\":\"chassis.can\",\"instance\":\"FDCAN1\",\"capacity\":64,\"payload\":8}\n"
    );
    assert_eq!(
        crate::__can_record!("gimbal.can", [], 0, 0),
        "{\"domain\":\"can\",\"v\":1,\"id\":\"gimbal.can\",\"capacity\":0,\"payload\":0}\n"
    );
}

#[test]
#[should_panic(expected = "reference manual")]
fn an_instance_is_an_uppercase_name() {
    check("chassis.can", &["fdcan1"]);
}

/// The words of `range` if `guard` was even and equal around the copy.
fn stable(words: &[AtomicU32], guard: usize) -> Option<Vec<u32>> {
    let before = words[guard].load(Acquire);
    let copy = words.iter().map(|word| word.load(Relaxed)).collect();
    fence(Acquire);
    (before & 1 == 0 && words[guard].load(Relaxed) == before).then_some(copy)
}

/// A reader that follows the format never accepts a mix of two frames.
#[test]
fn a_concurrent_reader_sees_whole_frames() {
    const CAPACITY: u64 = 8;
    const FRAMES: u64 = if cfg!(miri) { 100 } else { 100_000 };
    const ACCEPTED: u64 = if cfg!(miri) { 1 } else { 10_000 };
    // Start below 2^31 so that the slot guards wrap during the run.
    const FIRST: u64 = (1 << 31) - 50;
    let observer = aged::<{ CAPACITY as usize }, 64>(FIRST);
    let (done, accepted) = (AtomicBool::new(false), AtomicU64::new(0));
    let check = || {
        let all = observer.simulated_words();
        let Some(header) = stable(&all[..HEADER_WORDS], GUARD) else {
            return;
        };
        let received = u64::from(header[RX_LO]) | u64::from(header[RX_HI]) << 32;
        assert_eq!(header[BYTES_LO], ((received - FIRST) * 64) as u32);
        if received > FIRST {
            assert_eq!(header[LAST_LO], (received - 1) as u32);
        }
        for sequence in received.saturating_sub(CAPACITY).max(FIRST)..received {
            let stride = SLOT_WORDS + 16;
            let start = HEADER_WORDS + (sequence % CAPACITY) as usize * stride;
            let Some(slot) = stable(&all[start..start + stride], SLOT_GUARD) else {
                continue;
            };
            if slot[SLOT_GUARD] != ((sequence + 1) * 2) as u32 {
                continue;
            }
            let low = sequence as u32;
            assert_eq!(slot[TIME_LO..=ID], [low, 0, low & 0x7ff]);
            assert!(
                slot[SLOT_WORDS..].iter().all(|&word| word == low),
                "{slot:x?}"
            );
            accepted.fetch_add(1, Relaxed);
        }
    };
    thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Acquire) {
                check();
            }
        });
        for sequence in FIRST.. {
            if sequence >= FIRST + FRAMES && accepted.load(Relaxed) >= ACCEPTED {
                break;
            }
            let data: Vec<u8> = (sequence as u32).to_le_bytes().repeat(16);
            let id = Id::Standard(sequence as u16 & 0x7ff);
            observer.record(sequence, &Frame::fd(id, &data, Fd::default()).unwrap());
        }
        done.store(true, Release);
    });
    // Once the writer stops, every retained frame is readable.
    let before = accepted.load(Relaxed);
    check();
    assert_eq!(accepted.load(Relaxed) - before, CAPACITY);
}
