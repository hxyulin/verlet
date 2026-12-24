//! Both ends use the catalog on the open handle. The caller supplies no type tags.
use crate::Error;
use verlet_core::probe::board::Action;
use verlet_core::{Capability, CapabilityId, Operation, Signature};

pub fn signature<'a>(
    mut catalog: impl Iterator<Item = &'a Capability>,
    id: &CapabilityId,
    operation: Operation,
) -> Result<&'a Signature, Error> {
    let cap = catalog
        .find(|c| &c.id == id)
        .ok_or_else(|| verlet_core::Error::UnknownCapability(id.clone()))?;
    cap.signature(operation)
        .ok_or_else(|| verlet_core::Error::UnsupportedOperation(id.clone(), operation).into())
}

/// Bytes of a flash image in one request.
pub const IMAGE_PART: usize = 512 * 1024;

pub fn action_name(action: Action) -> &'static str {
    match action {
        Action::Reset => "reset",
        Action::ResetAndHalt => "reset_halt",
        Action::Run => "run",
    }
}

pub const ACTIONS: [Action; 3] = [Action::Reset, Action::ResetAndHalt, Action::Run];
