//! Both ends use the catalog on the open handle. The caller supplies no type tags.
use crate::Error;
use verlet_core::{Capability, CapabilityId, Operation, Signature};

pub(crate) fn signature<'a>(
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

impl Error {
    pub(crate) fn uncertain() -> Self {
        Self::new(
            "outcome_unknown",
            "no reliable reply after submitting the operation. Check the target before retrying",
        )
    }
}
