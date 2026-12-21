//! Operation routes and subscription selection.

use crate::{Availability, BindingId, CapabilityId, Error, MAX_RATE_HZ, Operation, Source};
use std::fmt;

/// How a subscription receives observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acquisition {
    /// The connection schedules a read at each deadline.
    Poll,
    /// The provider delivers timestamped frames.
    Stream,
}

impl fmt::Display for Acquisition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Poll => "poll",
            Self::Stream => "stream",
        })
    }
}

/// Clock domain within the current connection. Both use microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockSource {
    /// Host observation time.
    Host,
    /// Target acquisition time.
    Target,
}

impl fmt::Display for ClockSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Host => "host",
            Self::Target => "target",
        })
    }
}

/// Acquisition contract for one subscribe binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionSpec {
    /// How the parent observation arrives.
    pub acquisition: Acquisition,
    /// Source of sample and gap timestamps.
    pub clock: ClockSource,
    /// Inclusive ceiling for a request, in hertz.
    pub max_rate_hz: u32,
}

/// One way of performing a single operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Stable within this connection, capability and operation.
    pub id: BindingId,
    /// Provider supplying the binding.
    pub source: Source,
    /// Operation implemented by this binding.
    pub operation: Operation,
    /// Readiness at discovery time.
    pub status: Availability,
    /// Present only for subscribe operations.
    pub subscription: Option<SubscriptionSpec>,
}

impl Binding {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self
            .status
            .reason()
            .is_some_and(|r| r.trim().is_empty() || r.contains(char::is_control))
        {
            return Err(Error::InvalidMetadata("binding reason"));
        }
        if let Some(spec) = self.subscription
            && !(1..=MAX_RATE_HZ).contains(&spec.max_rate_hz)
        {
            return Err(Error::InvalidMetadata("subscription binding"));
        }
        Ok(())
    }

    /// A mock route driven by the sampling clock.
    pub fn poll(id: BindingId, max_rate_hz: u32, clock: ClockSource) -> Self {
        Self::subscribe(id, max_rate_hz, clock, Acquisition::Poll)
    }

    /// A mock route fed by incoming frames.
    pub fn stream(id: BindingId, max_rate_hz: u32, clock: ClockSource) -> Self {
        Self::subscribe(id, max_rate_hz, clock, Acquisition::Stream)
    }

    fn subscribe(
        id: BindingId,
        max_rate_hz: u32,
        clock: ClockSource,
        acquisition: Acquisition,
    ) -> Self {
        Self {
            id,
            source: Source::Mock,
            operation: Operation::Subscribe,
            status: Availability::Available,
            subscription: Some(SubscriptionSpec {
                acquisition,
                clock,
                max_rate_hz,
            }),
        }
    }
}

/// Requirements for a watch. Unspecified constraints allow automatic selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchOptions {
    /// Requested rate in hertz.
    pub rate_hz: u32,
    /// Use only this binding if set.
    pub binding: Option<BindingId>,
    /// Require this clock domain if set.
    pub clock: Option<ClockSource>,
}

impl WatchOptions {
    /// Accept the first available route supporting this rate.
    pub fn new(rate_hz: u32) -> Self {
        Self {
            rate_hz,
            binding: None,
            clock: None,
        }
    }

    /// Pin the request to one binding, with no fallback.
    #[must_use]
    pub fn binding(mut self, id: BindingId) -> Self {
        self.binding = Some(id);
        self
    }

    /// Require timestamps from the specified clock.
    #[must_use]
    pub fn clock(mut self, clock: ClockSource) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Preview the route a watch would use from the capability's binding list.
    /// This does not start a subscription or check a particular field selection.
    ///
    /// # Errors
    /// Returns the same route, rate and clock errors as a watch request.
    pub fn resolve<'a>(
        &self,
        id: &CapabilityId,
        bindings: &'a [Binding],
    ) -> Result<&'a Binding, Error> {
        if !bindings.iter().any(|b| b.operation == Operation::Subscribe) {
            return Err(Error::UnsupportedOperation(
                id.clone(),
                Operation::Subscribe,
            ));
        }
        let candidates = match &self.binding {
            Some(requested) => {
                let route = bindings
                    .iter()
                    .find(|b| b.operation == Operation::Subscribe && b.id == *requested)
                    .ok_or_else(|| Error::UnknownBinding(requested.clone()))?;
                std::slice::from_ref(route)
            }
            None => bindings,
        };
        if !(1..=MAX_RATE_HZ).contains(&self.rate_hz) {
            return Err(Error::InvalidRate(self.rate_hz));
        }

        // Prefer the first ready route. If none works, explain the first route
        // that met both constraints, then distinguish rate from clock mismatch.
        let mut clock_matched = false;
        let mut unavailable = None;
        for binding in candidates {
            let Some(spec) = binding.subscription else {
                continue;
            };
            if self.clock.is_some_and(|clock| clock != spec.clock) {
                continue;
            }
            clock_matched = true;
            if self.rate_hz > spec.max_rate_hz {
                continue;
            }
            if binding.status == Availability::Available {
                return Ok(binding);
            }
            unavailable.get_or_insert(&binding.status);
        }
        if let Some(status) = unavailable {
            Err(Error::Unavailable(
                id.clone(),
                Operation::Subscribe,
                status.clone(),
            ))
        } else if clock_matched {
            Err(Error::InvalidRate(self.rate_hz))
        } else {
            Err(Error::ClockMismatch(id.clone()))
        }
    }
}
