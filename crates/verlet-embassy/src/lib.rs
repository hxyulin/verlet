//! An Embassy task that serves the Verlet firmware runtime over a USART.
//!
//! [`verlet_firmware::runtime`] is poll-based and knows no executor. This
//! crate moves its frames through any byte stream that implements
//! [`embedded_io_async::Read`] and [`embedded_io_async::Write`], such as
//! `RingBufferedUartRx` and `UartTx` of `embassy-stm32`. It is `no_std`,
//! allocates nothing and holds no `unsafe` code. This version is read-only,
//! as the runtime is.
//!
//! | Item | Use |
//! | --- | --- |
//! | [`Notify`] | A static the control tick signals when it has queued a record |
//! | [`serve`] | The body of the link task |
//! | [`now_us`] | The clock for [`Sampler::sample`](verlet_firmware::runtime::Sampler::sample) |
//! | `trace` | Task profiling from the executor's trace callbacks. Needs the `trace` feature |
//! | `task` | `#[embassy_executor::task]` with a name, a period and a deadline for the profiler. Needs the `macros` feature |
//!
//! # Example
//!
//! The control task samples. The link task serves. Both read one clock.
//!
//! ```
//! use embedded_io_async::{Read, Write};
//! use verlet_embassy::{Notify, now_us, serve};
//! use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime, Sampler};
//!
//! verlet_firmware::expose! {
//!     static CATALOG;
//!     "loop.ticks": [read, subscribe];
//! }
//!
//! static NOTIFY: Notify = Notify::new();
//!
//! fn wake() {
//!     NOTIFY.signal();
//! }
//!
//! /// Startup. Put the runtime in static storage, then split it once.
//! fn runtime() -> Runtime<4, 1024> {
//!     Runtime::new(&CATALOG, Config {
//!         tick_us: 1_000,
//!         link: Link::serial(921_600),
//!         wake: Some(wake),
//!         ..Config::DEFAULT
//!     })
//! }
//!
//! /// The control task, once per millisecond.
//! fn control_tick(sampler: &mut Sampler<'_>, ticks: u32) {
//!     verlet_firmware::watch!("loop.ticks": u32 = ticks);
//!     sampler.sample(now_us());
//! }
//!
//! /// The link task. It never returns.
//! async fn link(mut port: FramedPort<'static>, mut rx: impl Read, mut tx: impl Write) -> ! {
//!     serve(&mut port, &mut rx, &mut tx, &NOTIFY).await
//! }
//! ```
//!
//! `examples/h723-usart` in the repository is a complete STM32H723 image
//! with a DMA receive ring. It wraps the receiver to count the driver's
//! overrun, framing and noise errors, which [`serve`] cannot tell apart.
//!
//! # Time
//!
//! [`serve`] reads `embassy_time::Instant`. Pass [`now_us`] to
//! `Sampler::sample`, so the lease deadline and the sample timestamps share
//! one timebase. A lease lasts three seconds on that clock.
//!
//! # What the task does
//!
//! One task runs three loops that never cancel each other.
//!
//! - **Receive.** It awaits `rx.read` with a 64-byte buffer, checks the
//!   lease deadline, gives the bytes to the port and signals the transmit
//!   loop. A blocked transmitter does not stop it.
//! - **Transmit.** It copies up to 259 encoded bytes out of the port, then
//!   awaits `tx.write` until the driver has taken all of them. It handles a
//!   partial write of any size. With nothing to send it awaits the
//!   [`Notify`]. While the driver blocks, records collect in the sample ring.
//!   When the ring is full the sampler drops and counts. The control tick
//!   never waits.
//! - **Lease timer.** Every 100 ms it ends an expired lease, with or without
//!   I/O. The other two loops also check the deadline before they handle
//!   input or copy output. The sampler stops at the deadline on its own.
//!
//! The port sits in a `RefCell` that no loop borrows across an await.
//!
//! # Errors
//!
//! | Event | Action |
//! | --- | --- |
//! | `rx.read` fails | Count one fault, discard input up to the next delimiter |
//! | `rx.read` returns 0, or fails as not connected, reset, aborted or broken pipe | Link down |
//! | `tx.write` fails or returns 0 | Drop the rest of the copied bytes, link down |
//! | The lease expires or the link goes down during a write | The copied bytes still go out. Nothing queued behind them does |
//!
//! Link down ends the lease at once, discards queued output and resets the
//! framing in both directions. The next transmission starts with a
//! delimiter, so the host drops the cut frame and reads the next one whole.
//! The host attaches again with a new `HELLO`.
//!
//! Three failures in a row retry at once. Each further one waits 10 ms, so a
//! dead peripheral cannot starve the executor.
//!
//! # Cancellation
//!
//! No loop wraps an I/O future in `select`, so the task does not rely on a
//! driver's `read` or `write` being safe to cancel. Dropping the [`serve`]
//! future is a link down. Check the driver's own contract before reusing its
//! DMA buffer after that. A later [`serve`] on the same port starts with a
//! delimiter.
//!
//! # Priority
//!
//! Run the link task at or below the priority of the control task. Each
//! wake handles at most one receive buffer and one transmit buffer.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use core::cell::{Cell, RefCell};
use core::convert::Infallible;

use embassy_futures::{join::join3, yield_now};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{Error, ErrorKind, Read, Write};
use verlet_firmware::runtime::{FramedPort, frame::MAX_FRAME};

#[cfg(feature = "trace")]
pub mod trace;

/// Declares an Embassy task and names it for the profiler.
///
/// It takes what `#[embassy_executor::task]` takes, and expands to it. The
/// crate that uses it depends on `embassy-executor` itself.
///
/// ```ignore
/// use verlet_embassy as verlet;
///
/// #[verlet::task(name = "control", period_us = 1_000, deadline_us = 800, pool_size = 2)]
/// async fn control(mut sampler: Sampler<'static>) -> ! { /* ... */ }
///
/// spawner.spawn(control(sampler).unwrap());
/// ```
///
/// | Argument | Default | Meaning |
/// | --- | --- | --- |
/// | `name = "..."` | The function name | Label of every instance |
/// | `period_us = expr` | None | Intended interval between wakes. Reported, not enforced |
/// | `deadline_us = expr` | None | Longest time from a wake to the end of the poll that serves it |
/// | `pool_size = expr` | 1 | Passed to `embassy_executor::task` |
/// | `embassy_executor = path` | `::embassy_executor` | Passed to `embassy_executor::task` |
/// | `verlet = path` | `::verlet_embassy` | This crate, if the dependency is renamed |
///
/// Without the `trace` feature the expansion is `#[embassy_executor::task]`
/// on the unchanged function. The image holds no label.
///
/// With `trace`, the function you call wraps the Embassy task. It gets the
/// spawn token, gives the token's ID and the label to the profiler, and
/// returns the token. Spawning, `SpawnError::Busy` and the pool work as
/// before. The image needs one `profiler!` to link.
#[cfg(feature = "macros")]
pub use verlet_embassy_macros::task;

/// Picks one of the two expansions of `#[verlet::task]`.
#[cfg(all(feature = "macros", feature = "trace"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __task {
    (plain { $($plain:tt)* } traced { $($traced:tt)* }) => { $($traced)* };
}

/// Picks one of the two expansions of `#[verlet::task]`.
#[cfg(all(feature = "macros", not(feature = "trace")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __task {
    (plain { $($plain:tt)* } traced { $($traced:tt)* }) => { $($plain)* };
}

/// Bytes requested from one `rx.read`.
const RX_CHUNK: usize = 64;
/// One whole frame and the delimiter that follows a link down.
const TX_CHUNK: usize = MAX_FRAME + 1;
/// How often the lease deadline is checked without I/O.
const LEASE_POLL: Duration = Duration::from_millis(100);
/// Failures in a row that retry without a delay.
const FAST_RETRIES: u32 = 3;
/// The delay before each later retry.
const RETRY_DELAY: Duration = Duration::from_millis(10);

/// Wakes the link task from the control tick.
///
/// Keep one in a static per link and signal it from the function given as
/// [`Config::wake`](verlet_firmware::runtime::Config::wake). Only the
/// [`serve`] call of that link may wait on it.
///
/// ```
/// static NOTIFY: verlet_embassy::Notify = verlet_embassy::Notify::new();
///
/// fn wake() {
///     NOTIFY.signal();
/// }
/// ```
pub struct Notify(Signal<CriticalSectionRawMutex, ()>);

impl Notify {
    /// A notification that nobody has signalled.
    pub const fn new() -> Self {
        Self(Signal::new())
    }

    /// Wakes the waiting task, or the next one to wait. It takes a short
    /// critical section and never waits, so any context may call it.
    pub fn signal(&self) {
        self.0.signal(());
    }

    /// Waits for a signal sent since the last wait returned.
    pub async fn wait(&self) {
        self.0.wait().await;
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self::new()
    }
}

/// Target microseconds on the Embassy time driver. [`serve`] uses this
/// clock, so `Sampler::sample` must take the same one.
pub fn now_us() -> u64 {
    Instant::now().as_micros()
}

/// Serves `port` over the byte stream `rx` and `tx` until the future is
/// dropped.
///
/// `notify` is the one that [`Config::wake`] of this port's runtime signals.
/// The [crate documentation](crate) describes errors, backpressure and
/// cancellation.
///
/// [`Config::wake`]: verlet_firmware::runtime::Config::wake
pub async fn serve<R: Read, W: Write>(
    port: &mut FramedPort<'_>,
    rx: &mut R,
    tx: &mut W,
    notify: &Notify,
) -> ! {
    let link = Shared {
        port: RefCell::new(port),
        // Whatever ran before may have left half a frame on the wire.
        resync: Cell::new(true),
        notify,
    };
    // Declared before the loops, so it runs after their I/O futures drop.
    let _down = Down(&link);
    match join3(receive(&link, rx), transmit(&link, tx), lease(&link))
        .await
        .0 {}
}

/// What the three loops share. No borrow of `port` lives across an await.
struct Shared<'a, 'p> {
    port: RefCell<&'a mut FramedPort<'p>>,
    /// The next transmission starts with a delimiter.
    resync: Cell<bool>,
    notify: &'a Notify,
}

impl Shared<'_, '_> {
    fn down(&self) {
        self.port.borrow_mut().link_down();
        self.resync.set(true);
    }

    /// Copies encoded bytes into `chunk` and returns how many.
    fn fill(&self, chunk: &mut [u8; TX_CHUNK]) -> usize {
        let mut port = self.port.borrow_mut();
        port.poll(now_us());
        let mut len = 0;
        loop {
            let pending = port.pending();
            if pending.is_empty() {
                break;
            }
            if len == 0 && self.resync.take() {
                chunk[0] = 0;
                len = 1;
            }
            let count = pending.len().min(TX_CHUNK - len);
            if count == 0 {
                break;
            }
            chunk[len..len + count].copy_from_slice(&pending[..count]);
            port.advance(count);
            len += count;
        }
        len
    }
}

/// Ends the lease when the task is cancelled.
struct Down<'a, 'b, 'p>(&'a Shared<'b, 'p>);

impl Drop for Down<'_, '_, '_> {
    fn drop(&mut self) {
        self.0.down();
    }
}

/// Lets other tasks run after a failure, and waits once failures repeat.
async fn retry(failures: &mut u32) {
    *failures = failures.saturating_add(1);
    if *failures <= FAST_RETRIES {
        yield_now().await;
    } else {
        Timer::after(RETRY_DELAY).await;
    }
}

async fn receive<R: Read>(link: &Shared<'_, '_>, rx: &mut R) -> Infallible {
    let mut chunk = [0; RX_CHUNK];
    let mut failures = 0;
    loop {
        match rx.read(&mut chunk).await {
            Ok(count @ 1..) => {
                failures = 0;
                let now = now_us();
                let mut port = link.port.borrow_mut();
                port.poll(now);
                port.receive(&chunk[..count.min(RX_CHUNK)], now);
                drop(port);
                // A reply may be ready.
                link.notify.signal();
                continue;
            }
            Ok(_) => link.down(),
            Err(error) => match error.kind() {
                ErrorKind::NotConnected
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe => link.down(),
                // A break, a framing error, noise or an overrun.
                _ => link.port.borrow_mut().receive_fault(),
            },
        }
        retry(&mut failures).await;
    }
}

async fn transmit<W: Write>(link: &Shared<'_, '_>, tx: &mut W) -> Infallible {
    let mut chunk = [0; TX_CHUNK];
    let mut failures = 0;
    loop {
        let len = link.fill(&mut chunk);
        if len == 0 {
            link.notify.wait().await;
            continue;
        }
        let mut rest = &chunk[..len];
        while !rest.is_empty() {
            match tx.write(rest).await {
                Ok(count @ 1..) => {
                    failures = 0;
                    rest = &rest[count.min(rest.len())..];
                }
                // The rest of the chunk is lost, so its frame is cut.
                _ => {
                    link.down();
                    retry(&mut failures).await;
                    break;
                }
            }
        }
    }
}

async fn lease(link: &Shared<'_, '_>) -> Infallible {
    loop {
        Timer::after(LEASE_POLL).await;
        link.port.borrow_mut().poll(now_us());
    }
}
