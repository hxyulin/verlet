//! A bounded runtime that serves exposed scalars to a host on a cable.
//!
//! The host needs no ELF and no probe. It lists the typed catalog, reads
//! values and subscribes to sets of them. Each sample carries the target
//! time of its control tick and a sequence, so the host sees jitter as it
//! happened and counts every loss.
//!
//! The runtime is `no_std`, allocates nothing and never waits. It has three
//! parts, one per context.
//!
//! | Item | Context | Calls |
//! | --- | --- | --- |
//! | [`Runtime`] | Startup | `new`, `split` |
//! | [`Sampler`] | The control tick | `sample(now_us)` |
//! | [`Port`] or [`FramedPort`] | One transport context | messages or bytes, in and out |
//!
//! [`expose!`](crate::expose) lists what a host may use. Nothing else is
//! reachable. This stage serves reads and subscriptions. Writes are not
//! implemented, and no row can expose one. With the `trace` feature, a
//! `Trace` in the [`Config`] also hands profiler records to a host that
//! asks for them.
//!
//! ```
//! use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime};
//!
//! verlet_firmware::expose! {
//!     static CATALOG;
//!     "loop.ticks": [read, subscribe];
//! }
//!
//! let mut runtime = Runtime::<4, 1024>::new(&CATALOG, Config {
//!     tick_us: 1_000,
//!     link: Link::serial(921_600),
//!     ..Config::DEFAULT
//! });
//! let (mut sampler, port) = runtime.split();
//! let mut port = FramedPort::new(port);
//!
//! // The control tick, with the target's monotonic microseconds.
//! let now_us = 1_000;
//! verlet_firmware::watch!("loop.ticks": u32 = 1);
//! sampler.sample(now_us);
//!
//! // The transport context moves whatever bytes it has, and never blocks.
//! port.poll(now_us);
//! port.receive(&[], now_us);
//! let sent = port.pending().len();
//! port.advance(sent);
//! ```
//!
//! The same byte framing serves a USART, a USB bulk pipe and RTT. A
//! transport that delivers whole messages with its own integrity check uses
//! the [`Port`] directly.

pub mod frame;
pub mod wire;

#[doc(hidden)]
pub mod catalog;
mod port;
mod sampler;
#[cfg(test)]
mod tests;

use core::sync::atomic::AtomicU8;

pub use catalog::{Catalog, Descriptor};
pub use port::{FramedPort, Port};
pub use sampler::Sampler;

use port::{PortState, SetPort};
use sampler::{Control, SetLocal, SetShared, View};

/// Operations a link serves, however a row is exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operations(pub(crate) u8);

impl Operations {
    /// One-shot reads only.
    pub const READ: Self = Self(wire::ops::READ);
    /// Reads and subscriptions.
    pub const ALL: Self = Self(wire::ops::READ | wire::ops::SUBSCRIBE);
}

/// The sample budget of one link, in framed bytes per second. The device
/// refuses a subscription beyond it instead of filling the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub(crate) budget: u32,
}

impl Link {
    /// No budget check. For tests and links whose capacity is unknown.
    pub const UNMETERED: Self = Self { budget: u32::MAX };

    /// An 8N1 serial line at `baud`. Samples may use 80% of its ten bits
    /// per byte. The rest is for requests, replies and headroom.
    pub const fn serial(baud: u32) -> Self {
        Self {
            budget: baud / 10 / 5 * 4,
        }
    }

    /// A measured budget for samples, in bytes per second on the wire.
    pub const fn bytes_per_second(budget: u32) -> Self {
        Self { budget }
    }
}

/// A profiler whose records a host takes in batches. `verlet-embassy`
/// implements it for its `Profiler`.
///
/// The port calls it in the transport context, once per `TRACE` request.
/// The byte format belongs to the source and the host. `verlet-trace`
/// defines the one both use.
#[cfg(feature = "trace")]
pub trait Trace: Sync {
    /// Writes up to `limit` whole records at the front of `out`, oldest
    /// first, and returns their bytes and their number. A record that does
    /// not fit stays queued. With `rewind`, the label of every known task
    /// comes first. It must not wait.
    fn drain(&self, rewind: bool, limit: u8, out: &mut [u8]) -> (usize, u8);
}

/// How one [`Runtime`] samples and what its link carries.
#[derive(Clone, Copy)]
pub struct Config {
    /// Nominal microseconds between [`Sampler::sample`] calls. A host turns
    /// a rate into a period in ticks with it. Zero disables subscriptions.
    pub tick_us: u32,
    /// The sample budget.
    pub link: Link,
    /// What this link serves. A row never gains an operation from it.
    pub operations: Operations,
    /// Largest message this device accepts and sends, at most
    /// [`wire::MAX_MESSAGE`]. A transport with small frames lowers it.
    pub max_message: u8,
    /// Called at the end of a `sample` that queued a record or applied a
    /// subscription change, to wake the transport task. It runs in the
    /// control tick, so it must not wait.
    pub wake: Option<fn()>,
    /// The build and boot ID the image publishes for a probe. `HELLO`
    /// reports them once the control task has started. Zeros without one.
    pub identity: Option<&'static crate::swd::Identity>,
    /// The profiler a host may drain. `None` answers the request as not
    /// exposed. The field exists with the `trace` feature only, so build
    /// a `Config` from [`Config::DEFAULT`].
    #[cfg(feature = "trace")]
    pub trace: Option<&'static dyn Trace>,
}

impl Config {
    /// No subscriptions and no budget check until `tick_us` and `link` are set.
    pub const DEFAULT: Self = Self {
        tick_us: 0,
        link: Link::UNMETERED,
        operations: Operations::ALL,
        max_message: wire::MAX_MESSAGE as u8,
        wake: None,
        identity: None,
        #[cfg(feature = "trace")]
        trace: None,
    };
}

impl Default for Config {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The storage of one link: `SETS` subscription sets and a sample ring of
/// `QUEUE` bytes. Every buffer has this fixed size.
///
/// | Storage | Rule when full |
/// | --- | --- |
/// | Sample ring, `QUEUE` bytes | Drop the new record, count it, keep sampling |
/// | `SETS` sets of up to 32 handles | Refuse the request |
/// | One reply and one outgoing message, 250 bytes each | A new request is skipped and counted |
pub struct Runtime<const SETS: usize, const QUEUE: usize> {
    catalog: &'static Catalog,
    config: Config,
    control: Control,
    shared: [SetShared; SETS],
    ring: [AtomicU8; QUEUE],
    sampler: [SetLocal; SETS],
    port: PortState,
    sets: [SetPort; SETS],
}

impl<const SETS: usize, const QUEUE: usize> Runtime<SETS, QUEUE> {
    /// Checks the catalog against the configured message size and starts
    /// with no lease and no subscription.
    ///
    /// # Panics
    /// A firmware bug: more than 255 sets, a ring outside 64 to 65,535
    /// bytes, or a message size that cannot hold the `HELLO` reply, the
    /// longest `PING` reply or one whole catalog entry.
    pub fn new(catalog: &'static Catalog, config: Config) -> Self {
        let limit = usize::from(config.max_message);
        assert!(SETS <= 255, "a set slot is one byte");
        assert!(
            (64..=u16::MAX as usize).contains(&QUEUE),
            "the sample ring holds 64 to 65,535 bytes"
        );
        assert!(
            (wire::REPLY_HEADER + wire::INFO_LEN..=wire::MAX_MESSAGE).contains(&limit)
                && limit >= wire::REPLY_HEADER + 11 + 6 * SETS,
            "the message size cannot hold a hello or ping reply"
        );
        assert!(
            catalog
                .rows()
                .all(|row| catalog::DESCRIBE_PREFIX + row.encoded_len() <= limit),
            "a catalog entry does not fit one message"
        );
        Self {
            catalog,
            config,
            control: Control::new(),
            shared: [const { SetShared::new() }; SETS],
            ring: [const { AtomicU8::new(0) }; QUEUE],
            sampler: [const { SetLocal::new() }; SETS],
            port: PortState::new(),
            sets: [const { SetPort::new() }; SETS],
        }
    }

    /// One handle for the control tick and one for the transport context.
    ///
    /// The handles borrow the runtime, so a task that keeps one needs the
    /// runtime in static storage.
    pub fn split(&mut self) -> (Sampler<'_>, Port<'_>) {
        let view = View {
            control: &self.control,
            sets: &self.shared,
            ring: &self.ring,
        };
        let sampler = Sampler {
            view,
            catalog: self.catalog,
            wake: self.config.wake,
            sets: &mut self.sampler,
            lease: (0, 0),
            expired: false,
        };
        let port = Port {
            view,
            catalog: self.catalog,
            config: self.config,
            state: &mut self.port,
            sets: &mut self.sets,
        };
        (sampler, port)
    }
}
