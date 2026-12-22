//! Private operation plans. Only the live connection holds executable code.

use std::sync::Arc;
#[cfg(any(test, feature = "probe-rs", feature = "link"))]
use std::time::Instant;

use crate::mock::{MockDriver, MockSnapshot};
use crate::owner::Producer;
#[cfg(feature = "probe-rs")]
use crate::probe::RamRead;
use crate::session::Entry;
use crate::subscription::Schedule;
use crate::{
    Acquisition, Binding, CallError, CapabilityId, ClockSource, Descriptor, Error, Operation,
    SourceError, Value,
};

/// State synchronized with subscription claims. A reservation owns all the
/// inputs it needs so the driver never runs a callback under the registry lock.
pub(crate) enum Driver {
    Mock(MockDriver),
    /// Acquire a fresh observation per request on a monotonic host clock.
    #[cfg(any(test, feature = "probe-rs", feature = "link"))]
    Uncached(Instant),
}

impl Driver {
    pub fn mock_mut(&mut self) -> &mut MockDriver {
        match self {
            Self::Mock(driver) => driver,
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Uncached(_) => unreachable!("only a mock owner drives virtual time"),
        }
    }

    pub fn now(&self) -> u64 {
        match self {
            Self::Mock(driver) => driver.now(),
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Uncached(origin) => elapsed_us(*origin),
        }
    }

    pub fn invalidate(&mut self) {
        match self {
            Self::Mock(driver) => driver.invalidate(),
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Uncached(_) => {}
        }
    }

    pub fn forget(&mut self, id: &CapabilityId) {
        match self {
            Self::Mock(driver) => driver.forget(id),
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Uncached(_) => {}
        }
    }

    pub fn reserve(&mut self, entry: &Arc<Entry>, sample: &Sampler) -> Snapshot {
        match self {
            Self::Mock(driver) => Snapshot::Mock(driver.reserve(entry, sample)),
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Uncached(origin) => {
                Snapshot::Direct(*origin, Arc::clone(entry), Arc::clone(sample))
            }
        }
    }

    #[cfg(feature = "probe-rs")]
    pub fn reserve_memory(&self, entry: &Arc<Entry>, read: &Arc<RamRead>) -> Snapshot {
        let Self::Uncached(origin) = self else {
            unreachable!("only a probe owner registers memory reads")
        };
        Snapshot::Memory(*origin, Arc::clone(entry), Arc::clone(read))
    }
}

#[cfg(any(test, feature = "probe-rs", feature = "link"))]
fn elapsed_us(origin: Instant) -> u64 {
    micros_between(origin, Instant::now())
}

#[cfg(any(test, feature = "probe-rs", feature = "link"))]
fn micros_between(origin: Instant, end: Instant) -> u64 {
    u64::try_from(end.duration_since(origin).as_micros()).unwrap_or(u64::MAX)
}

pub(crate) enum Snapshot {
    Mock(MockSnapshot),
    #[cfg(any(test, feature = "probe-rs", feature = "link"))]
    Direct(Instant, Arc<Entry>, Sampler),
    #[cfg(feature = "probe-rs")]
    Memory(Instant, Arc<Entry>, Arc<RamRead>),
    /// A read whose reply carries the target's own time.
    #[cfg(feature = "link")]
    Timed(Arc<Entry>, TimedRead),
}

impl Snapshot {
    pub fn observe(&self, operation: Operation) -> Result<(u64, Arc<Value>), Error> {
        match self {
            Self::Mock(snapshot) => snapshot.observe(operation),
            #[cfg(any(test, feature = "probe-rs", feature = "link"))]
            Self::Direct(origin, entry, sample) => {
                let result = sample(elapsed_us(*origin));
                settle(*origin, entry, operation, result, Instant::now())
            }
            #[cfg(feature = "probe-rs")]
            Self::Memory(origin, entry, read) => {
                let result = read.sample();
                settle(*origin, entry, operation, result, Instant::now())
            }
            #[cfg(feature = "link")]
            Self::Timed(entry, read) => {
                let (time_us, result) = match read() {
                    Ok((time_us, value)) => (time_us, Ok(value)),
                    Err(error) => (0, Err(error)),
                };
                let observation = Observation::validate(result, entry.output(operation)?);
                let value = observation.value(&entry.capability.id, operation)?;
                Ok((time_us, Arc::clone(value)))
            }
        }
    }

    /// The read to run on a worker's own interface, if this is not a callback.
    #[cfg(feature = "probe-rs")]
    pub fn memory(&self) -> Option<&RamRead> {
        match self {
            Self::Memory(_, _, read) => Some(read),
            _ => None,
        }
    }

    /// Validate and time a memory read that the worker completed at `end`.
    #[cfg(feature = "probe-rs")]
    pub fn settle(
        &self,
        operation: Operation,
        result: Result<Value, SourceError>,
        end: Instant,
    ) -> Result<(u64, Arc<Value>), Error> {
        let Self::Memory(origin, entry, _) = self else {
            unreachable!("callbacks settle their own results")
        };
        settle(*origin, entry, operation, result, end)
    }
}

#[cfg(any(test, feature = "probe-rs", feature = "link"))]
fn settle(
    origin: Instant,
    entry: &Entry,
    operation: Operation,
    result: Result<Value, SourceError>,
    end: Instant,
) -> Result<(u64, Arc<Value>), Error> {
    let observation = Observation::validate(result, entry.output(operation)?);
    let value = observation.value(&entry.capability.id, operation)?;
    Ok((micros_between(origin, end), Arc::clone(value)))
}

// Both operations share the observation. Only the consumer knows whether
// a malformed result belongs to a read or a subscription.
#[derive(Debug)]
pub(crate) enum Observation {
    Value(Arc<Value>),
    Source(SourceError),
    InvalidResult,
}

impl Observation {
    pub fn validate(result: Result<Value, SourceError>, descriptor: &Descriptor) -> Self {
        match result {
            Ok(value) if descriptor.accepts(&value) => Self::Value(Arc::new(value)),
            Ok(_) => Self::InvalidResult,
            Err(error) => Self::Source(error),
        }
    }

    /// Returns the parent value, attributing a malformed one to the consumer's operation.
    pub fn value(&self, id: &CapabilityId, operation: Operation) -> Result<&Arc<Value>, Error> {
        match self {
            Self::Value(value) => Ok(value),
            Self::Source(error) => Err(Error::Source(error.clone())),
            Self::InvalidResult => Err(Error::InvalidResult(id.clone(), operation)),
        }
    }
}

/// Index in one connection's append-only plan table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RouteId(pub usize);

pub(crate) type Handler<I, O, E> = Arc<dyn Fn(I) -> Result<O, E> + Send + Sync>;
pub(crate) type Sampler = Handler<u64, Value, SourceError>;
/// One observation with the target time at which the device took it.
#[cfg(feature = "link")]
pub(crate) type TimedRead = Arc<dyn Fn() -> Result<(u64, Value), SourceError> + Send + Sync>;
pub(crate) type Start =
    Arc<dyn Fn(Producer, Schedule) -> Result<StreamHandle, Error> + Send + Sync>;

/// Owned by one live subscription. Dropping a scheduled handle removes its
/// deadline. External drivers can supply a stop callback, run outside the lock.
pub(crate) enum StreamHandle {
    Incoming(Option<Box<dyn FnOnce() + Send>>),
    Scheduled {
        sample: Sampler,
        schedule: Schedule,
        next: u64,
    },
}

impl<F: FnOnce() + Send + 'static> From<F> for StreamHandle {
    fn from(stop: F) -> Self {
        Self::Incoming(Some(Box::new(stop)))
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        if let Self::Incoming(stop) = self
            && let Some(stop) = stop.take()
        {
            stop();
        }
    }
}

#[derive(Clone)]
pub(crate) enum Plan {
    Read {
        clock: ClockSource,
        sample: Sampler,
    },
    Poll(Sampler),
    /// A read on the target clock, answered by a firmware runtime.
    #[cfg(feature = "link")]
    Timed(TimedRead),
    #[cfg(feature = "probe-rs")]
    MemoryRead(Arc<RamRead>),
    #[cfg(feature = "probe-rs")]
    MemoryPoll(Arc<RamRead>),
    #[cfg(feature = "probe-rs")]
    MemoryWrite(u64),
    #[cfg(feature = "probe-rs")]
    ParameterWrite(crate::probe::SdkPort),
    Stream(Start),
    Write(Handler<(u64, Value), (), CallError>),
    Invoke(Handler<Value, Value, CallError>),
}

impl Plan {
    pub fn matches(&self, binding: &Binding) -> bool {
        #[cfg(feature = "link")]
        if let Self::Timed(_) = self {
            return binding.operation == Operation::Read && binding.subscription.is_none();
        }
        #[cfg(feature = "probe-rs")]
        match self {
            Self::MemoryWrite(_) | Self::ParameterWrite(_) => {
                return binding.operation == Operation::Write;
            }
            Self::MemoryRead(_) => return binding.operation == Operation::Read,
            Self::MemoryPoll(_) => {
                return binding
                    .subscription
                    .is_some_and(|spec| spec.acquisition == Acquisition::Poll);
            }
            _ => {}
        }
        matches!(
            (
                self,
                binding.operation,
                binding.subscription.map(|spec| spec.acquisition)
            ),
            (Self::Read { .. }, Operation::Read, None)
                | (Self::Poll(_), Operation::Subscribe, Some(Acquisition::Poll))
                | (
                    Self::Stream(_),
                    Operation::Subscribe,
                    Some(Acquisition::Stream)
                )
                | (Self::Write(_), Operation::Write, None)
                | (Self::Invoke(_), Operation::Invoke, None)
        )
    }
}
