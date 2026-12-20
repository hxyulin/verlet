//! Both attachment strategies lend the same memory port to the reader.

use std::sync::Mutex;

use probe_rs::architecture::arm::{
    ArmDebugInterface, ArmError, FullyQualifiedApAddress, dp::DpAddress,
};
use probe_rs::config::{DebugSequence, Target};
use probe_rs::probe::{DebugProbeError, Probe};
use probe_rs::{Permissions, Session};

use super::{AttachMode, Error, ProbeSelector, SourceError, failed};

// Claim before opening. Never hold this lock during USB or session teardown.
static OPEN: Mutex<Vec<ProbeSelector>> = Mutex::new(Vec::new());

pub(super) struct Lease(ProbeSelector);

impl Lease {
    pub(super) fn reserve(selector: &ProbeSelector) -> Result<Self, Error> {
        let mut open = OPEN.lock().map_err(|_| failed("probe registry poisoned"))?;
        if open.contains(selector) {
            return Err(failed(format!("probe {selector} is busy")));
        }
        open.push(selector.clone());
        Ok(Self(selector.clone()))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        OPEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|s| s != &self.0);
    }
}

enum Backend {
    MemAp(Box<dyn ArmDebugInterface>),
    Debug(Box<Session>),
}

pub(super) struct Link {
    backend: Option<Backend>,
    port: FullyQualifiedApAddress,
    _lease: Lease,
}

impl Link {
    pub(super) fn attach(
        lease: Lease,
        mut probe: Probe,
        target: Target,
        ap: u8,
        mode: AttachMode,
    ) -> Result<Self, Error> {
        let backend = match mode {
            AttachMode::MemAp => {
                let DebugSequence::Arm(sequence) = target.debug_sequence else {
                    return Err(Error::InvalidMetadata("Arm debug sequence"));
                };
                probe.attach_to_unspecified().map_err(failed)?;
                let mut interface = probe.try_into_arm_debug_interface(sequence).map_err(
                    |(mut probe, error)| {
                        let _ = probe.detach();
                        failed(error)
                    },
                )?;
                if let Err(error) = interface.select_debug_port(DpAddress::Default) {
                    let _ = interface.close().detach();
                    return Err(failed(error));
                }
                Backend::MemAp(interface)
            }
            AttachMode::Debug => Backend::Debug(Box::new(
                probe
                    .attach(target, Permissions::default())
                    .map_err(failed)?,
            )),
        };
        Ok(Self {
            backend: Some(backend),
            port: FullyQualifiedApAddress::v1_with_default_dp(ap),
            _lease: lease,
        })
    }

    pub(super) fn read_word(&mut self, address: u64) -> Result<u32, SourceError> {
        let mut memory = match self.backend.as_mut().ok_or(SourceError::Disconnected)? {
            Backend::MemAp(interface) => interface.memory_interface(&self.port),
            Backend::Debug(session) => session
                .get_arm_interface()
                .and_then(|interface| interface.memory_interface(&self.port)),
        }
        .map_err(read_error)?;
        memory.read_word_32(address).map_err(read_error)
    }
}

fn read_error(error: impl std::error::Error + 'static) -> SourceError {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(err) = cause {
        if matches!(
            err.downcast_ref::<DebugProbeError>(),
            Some(
                DebugProbeError::Usb(_)
                    | DebugProbeError::NotAttached
                    | DebugProbeError::TargetNotFound
            )
        ) || matches!(
            err.downcast_ref::<ArmError>(),
            Some(ArmError::NoTargetResponse { .. } | ArmError::ReAttachRequired)
        ) {
            return SourceError::Disconnected;
        }
        cause = err.source();
    }
    SourceError::Failed(error.to_string())
}

impl Drop for Link {
    fn drop(&mut self) {
        // A full Session owns its own shutdown sequence.
        if let Some(Backend::MemAp(interface)) = self.backend.take() {
            let _ = interface.close().detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_loss_disconnects_but_a_bad_address_only_fails_the_source() {
        let lost = ArmError::Probe(DebugProbeError::NotAttached);
        assert_eq!(read_error(lost), SourceError::Disconnected);
        assert_eq!(
            read_error(ArmError::ReAttachRequired),
            SourceError::Disconnected
        );
        assert!(matches!(
            read_error(ArmError::OutOfBounds),
            SourceError::Failed(_)
        ));
    }
}
