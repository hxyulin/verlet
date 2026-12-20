//! Private operation plans. Only the live connection holds executable code.

use std::sync::Arc;
#[cfg(any(test, feature = "probe-rs"))]
use std::time::Instant;

use crate::mock::{MockDriver, MockSnapshot};
use crate::owner::Producer;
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
    #[cfg(any(test, feature = "probe-rs"))]
    Uncached(Instant),
}

impl Driver {
    pub fn mock_mut(&mut self) -> &mut MockDriver {
        match self {
            Self::Mock(driver) => driver,
            #[cfg(any(test, feature = "probe-rs"))]
            Self::Uncached(_) => unreachable!("only a mock owner drives virtual time"),
        }
    }

    pub fn now(&self) -> u64 {
        match self {
            Self::Mock(driver) => driver.now(),
            #[cfg(any(test, feature = "probe-rs"))]
            Self::Uncached(origin) => elapsed_us(*origin),
        }
    }

    pub fn invalidate(&mut self) {
        match self {
            Self::Mock(driver) => driver.invalidate(),
            #[cfg(any(test, feature = "probe-rs"))]
            Self::Uncached(_) => {}
        }
    }

    pub fn reserve(&mut self, entry: &Arc<Entry>, sample: &Sampler) -> Snapshot {
        match self {
            Self::Mock(driver) => Snapshot::Mock(driver.reserve(entry, sample)),
            #[cfg(any(test, feature = "probe-rs"))]
            Self::Uncached(origin) => {
                Snapshot::Direct(*origin, Arc::clone(entry), Arc::clone(sample))
            }
        }
    }
}

#[cfg(any(test, feature = "probe-rs"))]
fn elapsed_us(origin: Instant) -> u64 {
    u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)
}

pub(crate) enum Snapshot {
    Mock(MockSnapshot),
    #[cfg(any(test, feature = "probe-rs"))]
    Direct(Instant, Arc<Entry>, Sampler),
}

impl Snapshot {
    pub fn observe(&self, operation: Operation) -> Result<(u64, Arc<Value>), Error> {
        match self {
            Self::Mock(snapshot) => snapshot.observe(operation),
            #[cfg(any(test, feature = "probe-rs"))]
            Self::Direct(origin, entry, sample) => {
                let descriptor = entry.output(operation)?;
                let result = sample(elapsed_us(*origin));
                let completed = elapsed_us(*origin);
                let observation = Observation::validate(result, descriptor);
                let value = observation.value(&entry.capability.id, operation)?;
                Ok((completed, Arc::clone(value)))
            }
        }
    }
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
    Read { clock: ClockSource, sample: Sampler },
    Poll(Sampler),
    Stream(Start),
    Write(Handler<Value, (), CallError>),
    Invoke(Handler<Value, Value, CallError>),
}

impl Plan {
    pub fn matches(&self, binding: &Binding) -> bool {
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
