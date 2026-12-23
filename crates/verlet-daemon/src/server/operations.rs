//! Connection-scoped resources and operation dispatch. Never hold the connection
//! mutex across target I/O, including the fresh read of a checked write.
use super::{Conn, Error, MAX_RESOURCES, pb, reply};
use crate::operations::signature;
use std::sync::{Arc, Mutex};
use verlet_core::{
    CapabilityId, CheckedWrite, Descriptor, Operation, ParameterSnapshot, Session, Value,
    WriteJournal, probe::live::PendingCapture,
};
use verlet_wire as wire;

pub(super) enum Resource {
    Permit,
    Snapshot {
        handle: u64,
        id: CapabilityId,
        baseline: ParameterSnapshot,
    },
    Journal(WriteJournal),
    Trace(Arc<TraceReader>),
    /// Publishes itself when dropped, so a lost client loses no capture.
    Capture(PendingCapture),
    /// Uploaded parts of a flash image, by address.
    Image(Vec<(u64, Vec<u8>)>),
}

// Keep the permit alive through an in-flight read even if its connection
// closes. Parallel requests on the same resource must not race for bytes.
pub(super) struct TraceReader {
    session: Mutex<Session>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

fn input(
    value: Option<wire::pb::Value>,
    desc: &Descriptor,
    id: &CapabilityId,
) -> Result<Value, Error> {
    value
        .and_then(|v| wire::decode(v, desc).ok())
        .ok_or_else(|| verlet_core::Error::TypeMismatch(id.clone()).into())
}

fn decode_call(
    session: &Session,
    call: pb::Call,
    op: Operation,
) -> Result<(CapabilityId, Value), Error> {
    let id = call.capability.parse()?;
    let desc = signature(session.capabilities(), &id, op)?
        .input()
        .expect("write and invoke take input");
    let value = input(call.input, desc, &id)?;
    Ok((id, value))
}

impl Conn {
    pub(super) fn store(&self, resource: Resource) -> Result<pb::Resource, Error> {
        let mut state = self.lock();
        if self.is_closed() {
            return Err(Error::lost());
        }
        if state.resources.len() >= MAX_RESOURCES {
            return Err(Error::new(
                "busy",
                "too many open edits, permits or readers",
            ));
        }
        state.next_resource += 1;
        let id = state.next_resource;
        state.resources.insert(id, resource);
        Ok(pb::Resource { id })
    }

    pub(super) fn issue_permit(&self) -> Result<reply::Body, Error> {
        self.store(Resource::Permit).map(reply::Body::Resource)
    }

    fn authorized(&self, permit: Option<u64>) -> bool {
        !self.is_closed()
            && permit
                .is_none_or(|id| matches!(self.lock().resources.get(&id), Some(Resource::Permit)))
    }

    pub(super) fn write(&self, call: pb::Call) -> Result<reply::Body, Error> {
        let session = self.session(call.handle)?;
        let (id, value) = decode_call(&session, call, Operation::Write)?;
        session.write(&id, value)?;
        Ok(reply::Body::Done(pb::Done {}))
    }

    pub(super) fn invoke(&self, call: pb::Call) -> Result<reply::Body, Error> {
        let session = self.session(call.handle)?;
        let (id, value) = decode_call(&session, call, Operation::Invoke)?;
        let output = signature(session.capabilities(), &id, Operation::Invoke)?
            .output()
            .expect("procedure result");
        let result = session.invoke(&id, value)?;
        Ok(reply::Body::Result(wire::encode(&result, output)))
    }

    pub(super) fn read_parameter(&self, request: pb::ReadParameter) -> Result<reply::Body, Error> {
        let session = self.session(request.handle)?;
        let id = request.capability.parse()?;
        let output = signature(session.capabilities(), &id, Operation::Read)?
            .output()
            .expect("read result");
        let baseline = session.read_parameter(&id)?;
        let value = wire::encode(baseline.value(), output);
        let evidence =
            baseline
                .firmware_identity()
                .zip(baseline.revision())
                .map(|(identity, revision)| pb::FirmwareEvidence {
                    build_id: identity.build_id.to_vec(),
                    boot_id: identity.boot_id,
                    generation: identity.generation,
                    revision,
                });
        let snapshot = self
            .store(Resource::Snapshot {
                handle: request.handle,
                id,
                baseline,
            })?
            .id;
        Ok(reply::Body::Parameter(pb::Parameter {
            snapshot,
            value: Some(value),
            evidence,
        }))
    }

    pub(super) fn replace(&self, edit: pb::Replace) -> Result<reply::Body, Error> {
        use pb::{checked_write::Outcome, replace::Baseline};
        let call = edit
            .call
            .ok_or_else(|| Error::invalid("missing replacement"))?;
        let handle = call.handle;
        let session = self.session(handle)?;
        let (id, value) = decode_call(&session, call, Operation::Write)?;
        let output = signature(session.capabilities(), &id, Operation::Read)?
            .output()
            .expect("read result");
        let allowed = || self.authorized(edit.permit);
        if !allowed() {
            return Err(verlet_core::Error::WriteCancelled(id).into());
        }
        let result = match edit
            .baseline
            .ok_or_else(|| Error::invalid("missing baseline"))?
        {
            Baseline::Expected(v) => {
                session.write_checked_if(&id, &input(Some(v), output, &id)?, value, allowed)?
            }
            Baseline::Snapshot(key) => {
                let baseline = match self.lock().resources.get(&key) {
                    Some(Resource::Snapshot {
                        handle: h,
                        id: i,
                        baseline,
                    }) if *h == handle && *i == id => baseline.clone(),
                    _ => return Err(verlet_core::Error::WriteCancelled(id).into()),
                };
                session.write_parameter_if(&baseline, value, allowed)?
            }
        };
        let outcome = match result {
            CheckedWrite::Conflict(actual) => Outcome::Conflict(wire::encode(&actual, output)),
            CheckedWrite::Unchanged => Outcome::Unchanged(pb::Done {}),
            CheckedWrite::Applied { readback: Ok(v) } => {
                Outcome::Readback(wire::encode(&v, output))
            }
            CheckedWrite::Applied { readback: Err(e) } => {
                Outcome::ReadbackFailure(Error::from(e).into())
            }
        };
        Ok(reply::Body::Checked(pb::CheckedWrite {
            outcome: Some(outcome),
        }))
    }

    pub(super) fn open_journal(&self, handle: u64) -> Result<reply::Body, Error> {
        let session = self.session(handle)?;
        self.store(Resource::Journal(session.write_journal()))
            .map(reply::Body::Resource)
    }

    pub(super) fn open_trace(&self, handle: u64) -> Result<reply::Body, Error> {
        let session = self.session(handle)?;
        if session.target().connection.interface != verlet_core::Interface::Runtime {
            return Err(verlet_core::Error::TraceUnsupported.into());
        }
        let core = session.id().expect("managed session");
        let slot = self
            .shared
            .lock()
            .sessions
            .values()
            .find(|attachment| attachment.core == core)
            .map(|attachment| Arc::clone(&attachment.trace))
            .ok_or_else(|| Error::new("disconnected", "session closed"))?;
        let permit = slot
            .try_acquire_owned()
            .map_err(|_| Error::new("busy", "this session already has a task trace reader"))?;
        session.rewind_trace()?;
        self.store(Resource::Trace(Arc::new(TraceReader {
            session: Mutex::new(session),
            _permit: permit,
        })))
        .map(reply::Body::Resource)
    }

    pub(super) fn read_trace(&self, key: u64) -> Result<reply::Body, Error> {
        let reader = match self.lock().resources.get(&key) {
            Some(Resource::Trace(reader)) => Arc::clone(reader),
            _ => return Err(Error::invalid("unknown task trace reader")),
        };
        let session = reader
            .session
            .try_lock()
            .map_err(|_| Error::new("busy", "a trace read is already in progress"))?;
        // Yield the serial driver between batches so samples, reads and
        // lease renewals can run even on a continuously busy target.
        let records = session
            .drain_trace(super::BATCH_EVENTS as u16)?
            .into_iter()
            .map(trace_record)
            .collect();
        Ok(reply::Body::Trace(wire::pb::TraceRecords { records }))
    }

    pub(super) fn poll_journal(&self, key: u64) -> Result<reply::Body, Error> {
        let (closed, event) = match self.lock().resources.get_mut(&key) {
            Some(Resource::Journal(reader)) => (reader.is_closed(), reader.poll()),
            _ => return Err(Error::invalid("unknown journal reader")),
        };
        if event.is_none() && closed {
            return Err(Error::new("disconnected", "session closed"));
        }
        Ok(reply::Body::Journal(pb::JournalEntry {
            event: event.as_ref().map(wire::journal),
        }))
    }
}

fn trace_record(record: verlet_core::TraceRecord) -> wire::pb::TraceRecord {
    use verlet_core::TraceRecord as Live;
    use verlet_recording::{TraceRecord, TraceTask};
    match record {
        Live::Event(event) => TraceRecord::Event(event),
        Live::Task {
            task,
            name,
            period_us,
            deadline_us,
        } => TraceRecord::Task(TraceTask {
            task,
            name,
            period_us,
            deadline_us,
        }),
    }
    .into()
}
