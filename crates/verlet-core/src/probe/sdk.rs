//! Resolved scalar SDK declarations can cross a process boundary without the ELF.
use std::collections::HashSet;

use super::{ProbeEntry, ProbeLayout, ProbeMemory, SdkPort};
use crate::{
    Capability, Descriptor, Error, Identity, MAX_RATE_HZ, MemoryRead, MemoryType, Operation, Role,
    Signature, TargetId,
};

/// A resolved SDK scalar. The receiving host validates these together
/// with [ProbeMemory::sdk_layout] before opening the adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct SdkSignal {
    /// Only operations exposed by the SDK binding.
    pub capability: Capability,
    /// Scalar storage, or the active word of a parameter slot.
    pub address: u64,
    /// Exact storage type.
    pub ty: MemoryType,
    /// Existing application storage, rather than an SDK-owned mirror.
    pub direct: bool,
    /// Shared request mailbox of a writable parameter.
    pub mailbox: Option<u64>,
    /// Build ID publication for identity-enabled SDK images.
    pub identity: Option<Identity>,
}

impl SdkSignal {
    /// Only for declarations validated by the ELF reader or sdk_layout.
    pub(super) fn entry(self) -> ProbeEntry {
        let port = self.mailbox.map(|mailbox| SdkPort {
            identity: self.identity,
            mailbox,
            slot: self.address,
            key: verlet_firmware::swd::wire::key(self.capability.id.as_str()),
        });
        let subscribe = self.capability.signature(Operation::Subscribe).is_some();
        ProbeEntry {
            identity: self.identity,
            port,
            capability: self.capability,
            read: MemoryRead::at(self.address, self.ty),
            max_rate_hz: subscribe.then_some(MAX_RATE_HZ),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        let cap = &self.capability;
        cap.validate()?;
        let invalid = Error::InvalidMetadata("SDK scalar declaration");
        if !cap
            .id
            .as_str()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            || cap.path != cap.id.as_str()
            || cap.roles.iter().enumerate().any(|(i, r)| {
                !matches!(r, Role::Parameter | Role::Signal) || cap.roles[..i].contains(r)
            })
            || (self.direct && (cap.roles != [Role::Signal] || self.mailbox.is_some()))
        {
            return Err(invalid);
        }
        // No route on this surface can opt in to debugger RAM writes.
        if self.mailbox.is_some() != cap.signature(Operation::Write).is_some()
            || self.mailbox.is_some_and(|base| {
                !base.is_multiple_of(4)
                    || self.ty != MemoryType::F32
                    || !cap.roles.contains(&Role::Parameter)
                    || cap.signature(Operation::Read).is_none()
            })
        {
            return Err(invalid);
        }
        let mut scalar = Descriptor::scalar(self.ty.into());
        let output =
            cap.operations
                .iter()
                .find_map(Signature::output)
                .ok_or(Error::InvalidMetadata(
                    "SDK scalar needs a read or subscription",
                ))?;
        scalar.unit = output.unit.clone();
        scalar.variants = output.variants.clone();
        for sig in &cap.operations {
            match sig {
                Signature::Read(d) | Signature::Subscribe(d) if d == &scalar => (),
                Signature::Write(d) if d.compatible_with(&scalar) => (),
                _ => return Err(invalid),
            }
        }
        Ok(())
    }
}

impl ProbeMemory {
    /// Recheck resolved SDK storage, operations, identity and chip accessibility.
    ///
    /// # Errors
    /// Rejects mixed images, invalid scalar declarations or conflicting storage.
    pub fn sdk_layout(self, id: TargetId, signals: Vec<SdkSignal>) -> Result<ProbeLayout, Error> {
        let mut storage = crate::sdk_storage::Storage::default();
        let identity = signals.first().and_then(|s| s.identity);
        let mailbox = signals.iter().find_map(|s| s.mailbox);
        if let Some(identity) = identity {
            storage.identity(identity);
        }
        if let Some(base) = mailbox {
            storage.mailbox(base, identity.is_some());
        }
        let mut keys = HashSet::new();
        let mut entries = Vec::with_capacity(signals.len());
        for signal in signals {
            signal.validate()?;
            if signal.identity != identity
                || (signal.mailbox.is_some() && signal.mailbox != mailbox)
            {
                return Err(Error::InvalidMetadata("mixed SDK image declarations"));
            }
            let direct = signal.direct;
            let entry = signal.entry();
            if let Some(port) = entry.port
                && !keys.insert(port.key)
            {
                return Err(Error::InvalidMetadata("duplicate SDK parameter key"));
            }
            storage.signal(&entry.read, entry.port.is_some(), direct);
            entries.push(entry);
        }
        if !storage.valid() {
            return Err(Error::InvalidMetadata(
                "overlapping or out-of-range SDK storage",
            ));
        }
        self.layout_entries(id, entries)
    }
}
