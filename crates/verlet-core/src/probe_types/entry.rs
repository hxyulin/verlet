//! What one live entry reads and writes, before a probe checks it.

#[cfg(any(feature = "elf", feature = "probe-rs"))]
use super::SdkSignal;
use super::{Identity, MemorySignal};
use crate::{
    Acquisition, Availability, Binding, Capability, ClockSource, Descriptor, MemoryRead, Operation,
    Role, Signature, Source, SubscriptionSpec,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SdkPort {
    pub mailbox: u64,
    pub slot: u64,
    pub key: u32,
    pub identity: Option<Identity>,
}

/// One validated source of operations for a probe layout. Ordinary
/// [`MemorySignal`]s never expose a write binding.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeEntry {
    pub(crate) identity: Option<Identity>,
    pub(crate) port: Option<SdkPort>,
    pub(crate) capability: Capability,
    pub(crate) read: MemoryRead,
    pub(crate) max_rate_hz: Option<u32>,
}

impl From<MemorySignal> for ProbeEntry {
    fn from(signal: MemorySignal) -> Self {
        let mut descriptor = Descriptor::scalar(signal.read.ty.into());
        descriptor.unit = signal.unit;
        let mut operations = vec![Signature::Read(descriptor.clone())];
        if signal.max_rate_hz.is_some() {
            operations.push(Signature::Subscribe(descriptor));
        }
        Self {
            port: None,
            identity: None,
            capability: Capability::new(signal.id, vec![Role::Signal], operations),
            read: signal.read,
            max_rate_hz: signal.max_rate_hz,
        }
    }
}

impl MemorySignal {
    /// Opt in to checked, direct RAM replacements for this one session.
    /// The firmware does not validate, acknowledge or persist these changes.
    pub fn into_debug_parameter(self) -> ProbeEntry {
        let mut entry = ProbeEntry::from(self);
        let read = entry
            .capability
            .signature(Operation::Read)
            .and_then(Signature::output)
            .expect("memory signal has a read");
        entry
            .capability
            .operations
            .push(Signature::Write(read.clone()));
        entry.capability.roles.push(Role::Parameter);
        entry
    }
}

#[cfg(any(feature = "elf", feature = "probe-rs"))]
impl SdkSignal {
    /// Only for declarations validated by the ELF reader or sdk_layout.
    pub(crate) fn entry(self) -> ProbeEntry {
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
            max_rate_hz: subscribe.then_some(crate::MAX_RATE_HZ),
        }
    }
}

#[cfg(feature = "elf")]
impl crate::elf::FirmwareCapability {
    /// Only a published operation becomes a live route. A declared write
    /// cannot turn a mirror into a debugger parameter.
    pub fn probe_entry(&self) -> Option<ProbeEntry> {
        Some(self.sdk_signal()?.entry())
    }

    /// Resolved, exposed SDK operations suitable for a remote attachment.
    /// Unavailable declarations and catalog-only entries have no live signal.
    pub fn sdk_signal(&self) -> Option<SdkSignal> {
        let binding = self.read_binding()?;
        let mut operations = binding.operations.clone();
        if self.mailbox.is_some() {
            operations.push(Operation::Write);
        }
        Some(SdkSignal {
            identity: self.identity,
            mailbox: self.mailbox,
            capability: self.declaration.subset(&operations).ok()?,
            address: binding.read.address,
            ty: binding.read.ty,
            direct: binding.source == crate::elf::SignalSource::Direct,
        })
    }
}

pub(crate) fn memory_binding(operation: Operation, rate: Option<u32>, mailbox: bool) -> Binding {
    Binding {
        id: if operation == Operation::Write {
            if mailbox {
                "swd-parameter"
            } else {
                "debug-ram"
            }
        } else {
            "swd"
        }
        .parse()
        .expect("fixed binding ID"),
        source: Source::Memory,
        operation,
        status: Availability::Unknown,
        subscription: (operation == Operation::Subscribe).then(|| SubscriptionSpec {
            acquisition: Acquisition::Poll,
            clock: ClockSource::Host,
            max_rate_hz: rate.expect("poll rate"),
        }),
    }
}

impl ProbeEntry {
    /// Recover a plain RAM declaration for a service connection. SDK routes
    /// and debugger writes must never be silently converted to memory reads.
    pub fn memory_signal(&self) -> Option<(MemorySignal, Option<Identity>)> {
        self.declared_as(ProbeEntry::from)
    }

    /// Recover the declaration of a direct RAM edit, made with
    /// [`MemorySignal::into_debug_parameter`].
    pub fn ram_edit(&self) -> Option<(MemorySignal, Option<Identity>)> {
        self.declared_as(MemorySignal::into_debug_parameter)
    }

    /// The signal that `declare` turns into this very entry.
    fn declared_as(
        &self,
        declare: fn(MemorySignal) -> Self,
    ) -> Option<(MemorySignal, Option<Identity>)> {
        let signal = MemorySignal {
            id: self.capability.id.clone(),
            read: self.read.clone(),
            unit: self
                .capability
                .signature(Operation::Read)?
                .output()?
                .unit
                .clone(),
            max_rate_hz: self.max_rate_hz,
        };
        (declare(signal.clone()).with_identity(self.identity) == *self)
            .then_some((signal, self.identity))
    }

    /// Carry the image contract when constructing an explicit DWARF view.
    /// An SDK entry always retains its own contract.
    #[must_use]
    pub fn with_identity(mut self, identity: Option<Identity>) -> Self {
        if self.port.is_none() && self.identity.is_none() {
            self.identity = identity;
        }
        self
    }

    /// Inspect potential bindings offline, before validating the selected chip.
    pub fn bindings(&self) -> Vec<Binding> {
        self.capability
            .operations
            .iter()
            .map(|sig| memory_binding(sig.operation(), self.max_rate_hz, self.port.is_some()))
            .collect()
    }
}
