//! Connection-scoped resources and operation dispatch. Never hold the connection
//! mutex across target I/O, including the fresh read of a checked write.
use super::{Conn, Error, MAX_RESOURCES, pb, reply};
use crate::operations::signature;
use verlet_core::{
    CapabilityId, CheckedWrite, Descriptor, Operation, ParameterSnapshot, Session, Value,
    WriteJournal,
};
use verlet_recording::wire;

pub(super) enum Resource {
    Permit,
    Snapshot {
        handle: u64,
        id: CapabilityId,
        baseline: ParameterSnapshot,
    },
    Journal(WriteJournal),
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
    fn store(&self, resource: Resource) -> Result<pb::Resource, Error> {
        let mut state = self.lock();
        if self.is_closed() {
            return Err(Error::lost());
        }
        if state.resources.len() >= MAX_RESOURCES {
            return Err(Error::new(
                "busy",
                "too many open edits, permits or journal readers",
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
