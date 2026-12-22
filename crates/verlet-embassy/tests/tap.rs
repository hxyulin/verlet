//! Runs the receive wrapper of `examples/h723-usart` against a scripted
//! reader. The tests compile the example's wrapper and signal catalog. No executor
//! and no hardware.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use embedded_io_async::{ErrorKind, ErrorType, Read};
use signals::{CATALOG, RX_FRAMING, RX_NOISE, RX_OVERRUNS};
use tap::{Report, Tap};

#[path = "../examples/h723-usart/src/signals.rs"]
mod signals;

#[path = "../examples/h723-usart/src/tap.rs"]
mod tap;

/// The mirrors are statics, so one test runs at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Takes the mirrors and clears what an earlier test left in them.
fn start() -> MutexGuard<'static, ()> {
    let guard = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for slot in [&RX_OVERRUNS, &RX_FRAMING, &RX_NOISE] {
        slot.publish(0);
    }
    guard
}

fn counts() -> [u32; 3] {
    [RX_OVERRUNS.last(), RX_FRAMING.last(), RX_NOISE.last()]
}

/// The errors of a USART driver. `serial` tells two errors of one cause apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    Overrun,
    Framing,
    Noise,
    Parity,
    BufferTooLong,
}

#[derive(Debug, PartialEq, Eq)]
struct Fault {
    cause: Cause,
    serial: u32,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} {}", self.cause, self.serial)
    }
}

impl std::error::Error for Fault {}

impl embedded_io_async::Error for Fault {
    /// As the real driver: every cause looks the same from here on.
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

/// The same mapping as `report` in the example.
fn report(fault: &Fault) -> Option<Report> {
    match fault.cause {
        Cause::Overrun => Some(Report::Overrun),
        Cause::Framing => Some(Report::Framing),
        Cause::Noise => Some(Report::Noise),
        Cause::Parity | Cause::BufferTooLong => None,
    }
}

enum Step {
    Bytes(&'static [u8]),
    Fail(Cause),
    /// The driver has nothing yet. The read stays pending for one poll.
    Wait,
}

#[derive(Default)]
struct Script {
    steps: VecDeque<Step>,
    /// Polls of the inner read.
    polls: usize,
    /// Inner reads that returned.
    returned: u32,
}

#[derive(Clone, Default)]
struct Rx(Rc<RefCell<Script>>);

impl Rx {
    fn with(steps: impl IntoIterator<Item = Step>) -> Self {
        let rx = Self::default();
        rx.0.borrow_mut().steps.extend(steps);
        rx
    }

    fn tapped(&self) -> Tap<Self> {
        Tap::new(self.clone(), report)
    }
}

impl ErrorType for Rx {
    type Error = Fault;
}

impl Read for Rx {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Fault> {
        std::future::poll_fn(|_| {
            let mut script = self.0.borrow_mut();
            script.polls += 1;
            let step = script.steps.pop_front().expect("a scripted step");
            let result = match step {
                Step::Wait => return Poll::Pending,
                Step::Bytes(bytes) => {
                    buf[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
                Step::Fail(cause) => Err(Fault {
                    cause,
                    serial: script.returned,
                }),
            };
            script.returned += 1;
            Poll::Ready(result)
        })
        .await
    }
}

/// One poll, as an executor would do it.
fn poll<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// Runs a read that the script lets finish at once.
fn read(tap: &mut Tap<Rx>, buf: &mut [u8]) -> Result<usize, Fault> {
    match poll(pin!(tap.read(buf))) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("the read is still pending"),
    }
}

#[test]
fn the_example_exposes_two_loop_signals_and_three_counters() {
    assert_eq!(CATALOG.len(), 5);
}

#[test]
fn bytes_pass_through_and_count_nothing() {
    let _guard = start();
    let rx = Rx::with([Step::Bytes(b"abc"), Step::Bytes(b""), Step::Bytes(b"de")]);
    let mut tap = rx.tapped();
    let mut buf = [0; 8];

    assert_eq!(read(&mut tap, &mut buf), Ok(3));
    assert_eq!(&buf[..3], b"abc");
    assert_eq!(read(&mut tap, &mut buf), Ok(0));
    assert_eq!(read(&mut tap, &mut buf), Ok(2));
    assert_eq!(&buf[..2], b"de");
    assert_eq!(counts(), [0, 0, 0]);
    assert_eq!(rx.0.borrow().polls, 3);
}

#[test]
fn each_error_adds_one_to_its_own_counter_and_returns_unchanged() {
    let _guard = start();
    let causes = [
        (Cause::Overrun, [1, 0, 0]),
        (Cause::Framing, [1, 1, 0]),
        (Cause::Noise, [1, 1, 1]),
        (Cause::Overrun, [2, 1, 1]),
        (Cause::Noise, [2, 1, 2]),
    ];
    let rx = Rx::with(causes.map(|(cause, _)| Step::Fail(cause)));
    let mut tap = rx.tapped();

    for (serial, (cause, expected)) in (0..).zip(causes) {
        // The serial shows this is the driver's own error, not a copy made
        // from its cause.
        assert_eq!(read(&mut tap, &mut [0; 8]), Err(Fault { cause, serial }));
        assert_eq!(counts(), expected);
    }
    // One inner read per outer read: no retry and no second reader.
    assert_eq!(rx.0.borrow().polls, causes.len());
}

#[test]
fn an_error_without_a_counter_is_forwarded_and_counts_nothing() {
    let _guard = start();
    let rx = Rx::with([Step::Fail(Cause::Parity), Step::Fail(Cause::BufferTooLong)]);
    let mut tap = rx.tapped();

    for (serial, cause) in [(0, Cause::Parity), (1, Cause::BufferTooLong)] {
        assert_eq!(read(&mut tap, &mut [0; 8]), Err(Fault { cause, serial }));
    }
    assert_eq!(counts(), [0, 0, 0]);
}

#[test]
fn a_counter_wraps_to_zero_and_leaves_the_others() {
    let _guard = start();
    RX_OVERRUNS.publish(u32::MAX - 1);
    RX_NOISE.publish(7);
    let rx = Rx::with([Step::Fail(Cause::Overrun), Step::Fail(Cause::Overrun)]);
    let mut tap = rx.tapped();

    assert!(read(&mut tap, &mut [0; 8]).is_err());
    assert_eq!(counts(), [u32::MAX, 0, 7]);
    assert!(read(&mut tap, &mut [0; 8]).is_err());
    assert_eq!(counts(), [0, 0, 7]);
}

#[test]
fn a_pending_read_counts_only_when_the_driver_returns() {
    let _guard = start();
    let rx = Rx::with([Step::Wait, Step::Wait, Step::Fail(Cause::Framing)]);
    let mut tap = rx.tapped();
    let mut buf = [0; 8];
    let mut reading = pin!(tap.read(&mut buf));

    assert!(poll(reading.as_mut()).is_pending());
    assert!(poll(reading.as_mut()).is_pending());
    assert_eq!(counts(), [0, 0, 0]);
    assert_eq!(
        poll(reading.as_mut()),
        Poll::Ready(Err(Fault {
            cause: Cause::Framing,
            serial: 0
        }))
    );
    assert_eq!(counts(), [0, 1, 0]);
}

#[test]
fn a_cancelled_read_counts_nothing_and_the_next_read_works() {
    let _guard = start();
    let rx = Rx::with([Step::Wait, Step::Fail(Cause::Overrun), Step::Bytes(b"ok")]);
    let mut tap = rx.tapped();
    let mut buf = [0; 8];

    {
        let mut reading = pin!(tap.read(&mut buf));
        assert!(poll(reading.as_mut()).is_pending());
        // Dropped here, before the driver returned anything.
    }
    assert_eq!(counts(), [0, 0, 0]);
    assert_eq!(rx.0.borrow().returned, 0);

    assert_eq!(
        read(&mut tap, &mut buf),
        Err(Fault {
            cause: Cause::Overrun,
            serial: 0
        })
    );
    assert_eq!(counts(), [1, 0, 0]);
    assert_eq!(read(&mut tap, &mut buf), Ok(2));
    assert_eq!(&buf[..2], b"ok");
    assert_eq!(counts(), [1, 0, 0]);
}

#[test]
fn reads_recover_after_errors_and_keep_the_totals() {
    let _guard = start();
    let rx = Rx::with([
        Step::Bytes(b"a"),
        Step::Fail(Cause::Noise),
        Step::Fail(Cause::Overrun),
        Step::Bytes(b"bc"),
        Step::Fail(Cause::Noise),
        Step::Bytes(b"d"),
    ]);
    let mut tap = rx.tapped();
    let mut buf = [0; 8];
    let mut received = Vec::new();
    let mut failed = 0;

    for _ in 0..6 {
        match read(&mut tap, &mut buf) {
            Ok(len) => received.extend_from_slice(&buf[..len]),
            Err(_) => failed += 1,
        }
    }
    assert_eq!(received, b"abcd");
    assert_eq!(failed, 3);
    assert_eq!(counts(), [1, 0, 2]);
}

#[test]
fn a_new_wrapper_continues_the_totals_since_boot() {
    let _guard = start();
    let rx = Rx::with([Step::Fail(Cause::Framing), Step::Fail(Cause::Framing)]);

    // A restarted link task wraps its receiver again.
    for expected in [1, 2] {
        let mut tap = rx.tapped();
        assert!(read(&mut tap, &mut [0; 8]).is_err());
        assert_eq!(counts(), [0, expected, 0]);
    }
}
