//! Runs the CAN receive adapter of `examples/h723-usart` on the host. No HAL
//! and no hardware.

use std::sync::atomic::Ordering::Relaxed;

use observe::{Parts, observe};
use verlet_firmware::can::{CanObserver, Id, wire::*};

#[path = "../examples/h723-usart/src/can/observe.rs"]
mod observe;

/// Neither `Clone` nor `Copy`, so a returned value is the one passed in.
#[derive(Debug, PartialEq, Eq)]
struct Envelope(u32);

static DATA: [u8; 64] = [0; 64];

fn parts(data: &[u8]) -> Parts<'_> {
    Parts {
        time_us: 7,
        id: Id::Standard(0x201),
        fdf: false,
        brs: false,
        rtr: false,
        data,
    }
}

type Observer = CanObserver<4, 8>;

fn word(observer: &Observer, index: usize) -> u32 {
    observer.simulated_words()[index].load(Relaxed)
}

/// Observes one frame and returns its flags, or `None` if it was not counted.
fn flags(parts: Parts<'static>) -> Option<u32> {
    let observer = Observer::new();
    let result: Result<_, ()> = observe(&observer, Ok(Envelope(1)), |_| parts);
    assert_eq!(result, Ok(Envelope(1)));
    assert_eq!(word(&observer, ERRORS), 0);
    (word(&observer, RX_LO) == 1).then(|| word(&observer, HEADER_WORDS + FLAGS))
}

#[test]
fn the_format_comes_from_each_frame() {
    assert_eq!(flags(parts(&DATA[..8])), Some(8));
    let extended = Parts {
        id: Id::Extended(0x201),
        ..parts(&[])
    };
    assert_eq!(flags(extended), Some(EXTENDED));
    let remote = Parts {
        rtr: true,
        ..parts(&DATA[..3])
    };
    assert_eq!(flags(remote), Some(RTR | 3));
    // The HAL has no ESI, so the frame says that it is unknown. The reserved
    // bit of a CAN FD frame can look like RTR and means nothing.
    let fd = Parts {
        fdf: true,
        brs: true,
        rtr: true,
        ..parts(&DATA)
    };
    assert_eq!(flags(fd), Some(FD | BRS | 15));
}

#[test]
fn results_pass_through_and_only_errors_count_as_errors() {
    let observer = Observer::new();
    let ok: Result<_, Envelope> = observe(&observer, Ok(Envelope(5)), |_| parts(&[1, 2]));
    assert_eq!(ok, Ok(Envelope(5)));
    let failed: Result<Envelope, _> = observe(&observer, Err(Envelope(9)), |_| unreachable!());
    assert_eq!(failed, Err(Envelope(9)));
    let counts = [RX_LO, BYTES_LO, ERRORS, FIFO_LOSS, QUEUE_DROPS].map(|i| word(&observer, i));
    assert_eq!(counts, [1, 2, 1, 0, 0]);
}

#[test]
fn a_frame_without_a_valid_format_reaches_the_application_uncounted() {
    assert_eq!(flags(parts(&DATA[..13])), None);
    let bad_id = Parts {
        id: Id::Standard(0x800),
        ..parts(&[])
    };
    assert_eq!(flags(bad_id), None);
}

#[path = "../examples/h723-usart/src/can/pattern.rs"]
mod pattern;

#[test]
fn bench_is_idle_until_a_fresh_whole_run_and_never_retries() {
    let mut runs = pattern::Runs::default();
    assert_eq!(pattern::ID, 0x5a1);
    for value in [0.0, -1.0, 1.5, f32::NAN, 16777216.0] {
        assert!(!runs.arm(value, true));
        assert!(runs.current().is_none());
    }
    assert!(runs.arm(0x123456 as f32, false));
    assert_eq!(runs.current(), Some((false, *b"VLT1\x56\x34\x12\0", 8)));
    assert_eq!(runs.sent(), Some(0x123456));
    assert!(runs.current().is_none());
    assert!(!runs.arm(0x123456 as f32, true));
    assert!(!runs.arm(1.0, false));
    assert!(runs.arm(16777215.0, true));
    assert_eq!(runs.abort(), 16777215);
    assert!(runs.current().is_none());
    assert!(!runs.arm(16777215.0, false));
}

#[test]
fn bench_sweep_counts_only_confirmations_and_consumes_busy_requests() {
    let mut runs = pattern::Runs::default();
    assert!(runs.arm(1.0, true));
    assert_eq!(runs.sent(), None);
    assert!(!runs.arm(2.0, false));
    for n in 0..18u8 {
        let (extended, bytes, len) = runs.current().unwrap();
        assert_eq!(extended, n >= 9);
        assert_eq!(len, usize::from(n % 9));
        assert_eq!(bytes, [n ^ 1, 0, 0, 0, b'V', b'L', b'T', b'1']);
        assert_eq!(runs.sent(), (n == 17).then_some(1));
    }
    assert!(runs.current().is_none());
    assert!(!runs.arm(2.0, false));
    assert!(runs.arm(3.0, true));
    assert_eq!(runs.sent(), None);
    assert_eq!(runs.abort(), 3);
    assert!(runs.current().is_none());
}
