//! Typed calls over an open catalog. All mutations are sent at most once.
use super::{Client, Error, Inner, Release, Session, pb, reply, request};
#[cfg(not(target_family = "wasm"))]
use crate::call::wait;
use crate::convert::signature;
use crate::{CheckedWrite, JournalEntry};
use std::sync::Arc;
use verlet_core::{CapabilityId, Descriptor, Operation, Value, probe::FirmwareIdentity};
use verlet_wire as wire;
use web_time::{Duration, Instant};

pub(super) struct Resource {
    id: u64,
    _release: Release,
    inner: Arc<Inner>,
}

impl Resource {
    #[cfg(feature = "probe-rs")]
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    fn check(&self, inner: &Arc<Inner>) -> Result<u64, Error> {
        if !Arc::ptr_eq(&self.inner, inner) {
            return Err(Error::invalid(
                "resource belongs to another daemon connection",
            ));
        }
        Ok(self.id)
    }
}

impl Inner {
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn acquire(
        self: &Arc<Self>,
        body: request::Body,
    ) -> Result<(Resource, Option<pb::Parameter>), Error> {
        wait(self.acquire_async(body))
    }

    async fn acquire_async(
        self: &Arc<Self>,
        body: request::Body,
    ) -> Result<(Resource, Option<pb::Parameter>), Error> {
        let (reply, release) = self.hold(body).await?;
        let (id, parameter) = match reply {
            reply::Body::Resource(r) => (r.id, None),
            reply::Body::Parameter(p) => (p.snapshot, Some(p)),
            _ => return Err(Error::malformed()),
        };
        Ok((
            Resource {
                id,
                _release: release,
                inner: Arc::clone(self),
            },
            parameter,
        ))
    }
}

/// A revocable gate for checked edits on one connection. Drop releases it
/// asynchronously. Use [Self::revoke] to wait until revocation takes effect.
pub struct WritePermit(Resource);

impl WritePermit {
    /// Stop edits still waiting to dispatch. Already dispatched calls finish.
    ///
    /// # Errors
    /// A broken connection cannot confirm revocation.
    #[cfg(not(target_family = "wasm"))]
    pub fn revoke(&self) -> Result<(), Error> {
        wait(self.revoke_async())
    }

    /// As [`Self::revoke`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn revoke_async(&self) -> Result<(), Error> {
        match self
            .0
            .inner
            .call_async(request::Body::Release(pb::Resource { id: self.0.id }))
            .await?
        {
            reply::Body::Done(_) => Ok(()),
            _ => Err(Error::malformed()),
        }
    }
}

impl Client {
    /// Start a sharing interval on this connection.
    ///
    /// # Errors
    /// Returns a service error if the permit could not be reserved.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_permit(&self) -> Result<WritePermit, Error> {
        wait(self.write_permit_async())
    }

    /// As [`Self::write_permit`]. Dropping the future releases the permit.
    ///
    /// # Errors
    /// As [`Self::write_permit`].
    pub async fn write_permit_async(&self) -> Result<WritePermit, Error> {
        let permit = request::Body::Permit(pb::Done {});
        Ok(WritePermit(self.inner.acquire_async(permit).await?.0))
    }
}

/// An exact read backed by a daemon-held baseline on its original handle.
pub struct ParameterSnapshot {
    resource: Resource,
    handle: u64,
    id: CapabilityId,
    value: Value,
    evidence: Option<(FirmwareIdentity, u32)>,
}

impl ParameterSnapshot {
    /// Value before conversion for presentation.
    pub fn value(&self) -> &Value {
        &self.value
    }
    /// Revision of an identity-checked SDK slot.
    pub fn revision(&self) -> Option<u32> {
        self.evidence.map(|x| x.1)
    }
    /// Identity checked around the slot read, when available.
    pub fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        self.evidence.map(|x| x.0)
    }
}

impl Session {
    fn output(&self, id: &CapabilityId, op: Operation) -> Result<&Descriptor, Error> {
        Ok(
            signature(self.entries.iter().map(|e| &e.capability), id, op)?
                .output()
                .expect("read or invoke"),
        )
    }

    fn call_input(
        &self,
        id: &CapabilityId,
        op: Operation,
        value: &Value,
    ) -> Result<pb::Call, Error> {
        let desc = signature(self.entries.iter().map(|e| &e.capability), id, op)?
            .input()
            .expect("write or invoke");
        if !desc.accepts_input(value) {
            return Err(verlet_core::Error::TypeMismatch(id.clone()).into());
        }
        Ok(pb::Call {
            handle: self.handle,
            capability: id.to_string(),
            input: Some(wire::encode(value, desc)),
        })
    }

    /// Send one replacement through a declared write handler.
    ///
    /// # Errors
    /// Returns validation, handler or connection errors. Never retry an unknown outcome.
    #[cfg(not(target_family = "wasm"))]
    pub fn write(&self, id: &CapabilityId, value: Value) -> Result<(), Error> {
        wait(self.write_async(id, value))
    }

    /// As [`Self::write`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn write_async(&self, id: &CapabilityId, value: Value) -> Result<(), Error> {
        let call = self.call_input(id, Operation::Write, &value)?;
        match self.inner.call_async(request::Body::Write(call)).await? {
            reply::Body::Done(_) => Ok(()),
            _ => Err(Error::uncertain()),
        }
    }

    /// Call a procedure once, preserving the declared result type.
    ///
    /// # Errors
    /// Returns validation, handler, result or connection errors. Never retries.
    #[cfg(not(target_family = "wasm"))]
    pub fn invoke(&self, id: &CapabilityId, value: Value) -> Result<Value, Error> {
        wait(self.invoke_async(id, value))
    }

    /// As [`Self::invoke`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn invoke_async(&self, id: &CapabilityId, value: Value) -> Result<Value, Error> {
        let call = self.call_input(id, Operation::Invoke, &value)?;
        let output = self.output(id, Operation::Invoke)?;
        match self.inner.call_async(request::Body::Invoke(call)).await? {
            reply::Body::Result(v) => wire::decode(v, output).map_err(|_| Error::uncertain()),
            _ => Err(Error::uncertain()),
        }
    }

    /// Read a fresh baseline including any firmware identity and slot revision.
    ///
    /// # Errors
    /// Returns read errors or a resource limit error. Drop the snapshot to release it.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_parameter(&self, id: &CapabilityId) -> Result<ParameterSnapshot, Error> {
        wait(self.read_parameter_async(id))
    }

    /// As [`Self::read_parameter`]. Dropping the future releases the baseline.
    ///
    /// # Errors
    /// As [`Self::read_parameter`].
    pub async fn read_parameter_async(
        &self,
        id: &CapabilityId,
    ) -> Result<ParameterSnapshot, Error> {
        let output = self.output(id, Operation::Read)?;
        let (resource, p) = self
            .inner
            .acquire_async(request::Body::Parameter(pb::ReadParameter {
                handle: self.handle,
                capability: id.to_string(),
            }))
            .await?;
        let p = p.ok_or_else(Error::malformed)?;
        let value = wire::decode(p.value.ok_or_else(Error::malformed)?, output)?;
        let evidence = p
            .evidence
            .map(|e| {
                Ok::<_, Error>((
                    FirmwareIdentity {
                        build_id: e.build_id.try_into().map_err(|_| Error::malformed())?,
                        boot_id: e.boot_id,
                        generation: e.generation,
                    },
                    e.revision,
                ))
            })
            .transpose()?;
        Ok(ParameterSnapshot {
            resource,
            handle: self.handle,
            id: id.clone(),
            value,
            evidence,
        })
    }

    /// Compare, dispatch and verify within one daemon-side reservation.
    ///
    /// # Errors
    /// Reports validation, cancellation, handler and transport failures.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_checked(
        &self,
        id: &CapabilityId,
        expected: &Value,
        value: Value,
    ) -> Result<CheckedWrite, Error> {
        self.write_checked_if(id, expected, value, None)
    }

    /// Like [Self::write_checked], with an optional gate checked before dispatch.
    ///
    /// # Errors
    /// Returns an error if the permit is foreign or revoked, or the write fails.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_checked_if(
        &self,
        id: &CapabilityId,
        expected: &Value,
        value: Value,
        permit: Option<&WritePermit>,
    ) -> Result<CheckedWrite, Error> {
        wait(self.write_checked_if_async(id, expected, value, permit))
    }

    /// As [`Self::write_checked_if`]. Dropping the future after its first poll
    /// does not cancel the write. Revoke the permit for that.
    ///
    /// # Errors
    /// As [`Self::write_checked_if`].
    pub async fn write_checked_if_async(
        &self,
        id: &CapabilityId,
        expected: &Value,
        value: Value,
        permit: Option<&WritePermit>,
    ) -> Result<CheckedWrite, Error> {
        let output = self.output(id, Operation::Read)?;
        if !output.accepts(expected) {
            return Err(verlet_core::Error::TypeMismatch(id.clone()).into());
        }
        self.replace(
            id,
            pb::replace::Baseline::Expected(wire::encode(expected, output)),
            value,
            permit,
        )
        .await
    }

    /// Apply against a saved baseline, checking boot identity and revision when available.
    ///
    /// # Errors
    /// Returns an error for a foreign baseline, invalid permit or failed operation.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_parameter_if(
        &self,
        baseline: &ParameterSnapshot,
        value: Value,
        permit: Option<&WritePermit>,
    ) -> Result<CheckedWrite, Error> {
        wait(self.write_parameter_if_async(baseline, value, permit))
    }

    /// As [`Self::write_parameter_if`]. Dropping the future after its first
    /// poll does not cancel the write. Revoke the permit for that.
    ///
    /// # Errors
    /// As [`Self::write_parameter_if`].
    pub async fn write_parameter_if_async(
        &self,
        baseline: &ParameterSnapshot,
        value: Value,
        permit: Option<&WritePermit>,
    ) -> Result<CheckedWrite, Error> {
        if self.handle != baseline.handle {
            return Err(Error::invalid("parameter belongs to another handle"));
        }
        let snapshot = baseline.resource.check(&self.inner)?;
        self.replace(
            &baseline.id,
            pb::replace::Baseline::Snapshot(snapshot),
            value,
            permit,
        )
        .await
    }

    async fn replace(
        &self,
        id: &CapabilityId,
        baseline: pb::replace::Baseline,
        value: Value,
        permit: Option<&WritePermit>,
    ) -> Result<CheckedWrite, Error> {
        use pb::checked_write::Outcome;
        let call = self.call_input(id, Operation::Write, &value)?;
        let output = self.output(id, Operation::Read)?;
        let request = pb::Replace {
            call: Some(call),
            baseline: Some(baseline),
            permit: permit.map(|p| p.0.check(&self.inner)).transpose()?,
        };
        let request = request::Body::Replace(request);
        let reply::Body::Checked(result) = self.inner.call_async(request).await? else {
            return Err(Error::uncertain());
        };
        Ok(match result.outcome.ok_or_else(Error::uncertain)? {
            Outcome::Conflict(v) => CheckedWrite::Conflict(wire::decode(v, output)?),
            Outcome::Unchanged(_) => CheckedWrite::Unchanged,
            Outcome::Readback(v) => CheckedWrite::Applied {
                readback: wire::decode(v, output).map_err(Error::from),
            },
            Outcome::ReadbackFailure(f) => CheckedWrite::Applied {
                readback: Err(f.into()),
            },
        })
    }

    /// Subscribe to the session's writes from now on, across all clients.
    ///
    /// # Errors
    /// Returns a service error if the daemon cannot open a reader.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_journal(&self) -> Result<WriteJournal, Error> {
        wait(self.write_journal_async())
    }

    /// As [`Self::write_journal`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn write_journal_async(&self) -> Result<WriteJournal, Error> {
        Ok(WriteJournal(
            self.inner
                .acquire_async(request::Body::Journal(pb::OpenJournal {
                    handle: self.handle,
                }))
                .await?
                .0,
        ))
    }

    /// Reserve the firmware task trace for this reader. Reading begins on
    /// the first call to [`Trace::read`]. Ordinary watches stay independent.
    ///
    /// # Errors
    /// Returns `busy` if another reader holds the trace, or an error if the
    /// attachment does not use a serial link or the daemon lacks support.
    #[cfg(not(target_family = "wasm"))]
    pub fn trace(&self) -> Result<Trace, Error> {
        wait(self.trace_async())
    }

    /// As [`Self::trace`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn trace_async(&self) -> Result<Trace, Error> {
        let open = request::Body::OpenTrace(pb::OpenTrace {
            handle: self.handle,
        });
        Ok(Trace {
            resource: self.inner.acquire_async(open).await?.0,
            retry: None,
        })
    }
}

/// A single consumer of the target's event ring. Drop it to release the slot.
pub struct Trace {
    resource: Resource,
    retry: Option<(Instant, Duration)>,
}

impl Trace {
    /// Fetch one bounded batch in observation order. An empty batch means
    /// no events were available within the link's current byte budget.
    /// After an empty reply, reads return empty for 5 to 100 ms to let
    /// a slow link accumulate enough credit for a complete record.
    ///
    /// # Errors
    /// Fails on unsupported firmware, disconnect or a malformed reply.
    /// A failed read can have consumed events. End the capture on error.
    #[cfg(not(target_family = "wasm"))]
    pub fn read(&mut self) -> Result<Vec<verlet_recording::TraceRecord>, Error> {
        wait(self.read_async())
    }

    /// As [`Self::read`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn read_async(&mut self) -> Result<Vec<verlet_recording::TraceRecord>, Error> {
        if self.retry.is_some_and(|(at, _)| Instant::now() < at) {
            return Ok(Vec::new());
        }
        let read = request::Body::ReadTrace(pb::Resource {
            id: self.resource.id,
        });
        let reply::Body::Trace(batch) = self.resource.inner.call_async(read).await? else {
            return Err(Error::malformed());
        };
        // Even an empty TRACE reply spends a frame header. Polling faster
        // than the reserve refills can otherwise starve the ring forever.
        self.retry = batch.records.is_empty().then(|| {
            let delay = self.retry.map_or(Duration::from_millis(5), |(_, last)| {
                (last * 2).min(Duration::from_millis(100))
            });
            (Instant::now() + delay, delay)
        });
        if batch.records.len() > usize::from(verlet_core::link::TRACE_BATCH) {
            return Err(Error::malformed());
        }
        batch
            .records
            .into_iter()
            .map(|record| record.try_into().map_err(|_| Error::malformed()))
            .collect()
    }
}

/// Independent daemon-side cursor with a 256-write backlog.
pub struct WriteJournal(Resource);

impl WriteJournal {
    /// Make one round trip without waiting for new writes.
    ///
    /// # Errors
    /// Returns a transport error or a terminal disconnect after session closure.
    #[cfg(not(target_family = "wasm"))]
    pub fn poll(&mut self) -> Result<Option<JournalEntry>, Error> {
        wait(self.poll_async())
    }

    /// As [`Self::poll`].
    ///
    /// # Errors
    /// As the blocking call.
    pub async fn poll_async(&mut self) -> Result<Option<JournalEntry>, Error> {
        let reply::Body::Journal(entry) = self
            .0
            .inner
            .call_async(request::Body::PollJournal(pb::Resource { id: self.0.id }))
            .await?
        else {
            return Err(Error::malformed());
        };
        entry
            .event
            .map(|event| {
                let (sequence, _, kind) = wire::change(event.body.ok_or_else(Error::malformed)?)?;
                Ok(JournalEntry { sequence, kind })
            })
            .transpose()
    }
}
