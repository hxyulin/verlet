//! Both attachment strategies lend the same memory port to the reader.

use std::sync::Mutex;

use probe_rs::architecture::arm::{
    ArmDebugInterface, ArmError, FullyQualifiedApAddress, dp::DpAddress, memory::ArmMemoryInterface,
};
use probe_rs::config::{DebugSequence, Target};
use probe_rs::probe::{DebugProbeError, Probe};
use probe_rs::{Permissions, Session};

use super::{AttachMode, Error, Memory, MemoryDevice, ProbeSelector, SourceError, failed};

// Claim before opening. Never hold this lock during USB or session teardown.
static OPEN: Mutex<Vec<ProbeSelector>> = Mutex::new(Vec::new());

pub(super) struct Lease(ProbeSelector);

impl Lease {
    pub(super) fn reserve(selector: &ProbeSelector) -> Result<Self, Error> {
        let mut open = OPEN.lock().map_err(|_| failed("probe registry poisoned"))?;
        if open.contains(selector) {
            return Err(Error::ProbeBusy);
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
    pub(super) scatter: bool,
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
        // The fork implements packed address/data pairs on the CMSIS-DAP
        // backend. Other drivers implement the API as a loop of single reads.
        let scatter = cfg!(feature = "probe-rs-batch")
            && Probe::try_into::<probe_rs::probe::cmsisdap::CmsisDap>(&mut probe).is_some();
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
            scatter,
            _lease: lease,
        })
    }
}

impl MemoryDevice for Link {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        let memory = match self.backend.as_mut().ok_or(SourceError::Disconnected)? {
            Backend::MemAp(interface) => interface.memory_interface(&self.port),
            Backend::Debug(session) => session
                .get_arm_interface()
                .and_then(|interface| interface.memory_interface(&self.port)),
        }
        .map_err(read_error)?;
        Ok(Box::new(Port {
            memory,
            #[cfg(feature = "probe-rs-batch")]
            cmsis_dap: self.scatter,
        }))
    }
}

/// A configured memory port that borrows its link.
struct Port<'link> {
    memory: Box<dyn ArmMemoryInterface + 'link>,
    #[cfg(feature = "probe-rs-batch")]
    cmsis_dap: bool,
}

impl Memory for Port<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        #[cfg(feature = "probe-rs-batch")]
        if self.cmsis_dap && words.len() > 1 {
            return self
                .memory
                .read_independent_32(address, words)
                .map_err(|e| transfer_error(e, true));
        }
        self.memory.read_32(address, words).map_err(read_error)
    }

    #[cfg(feature = "probe-rs-batch")]
    fn read_scattered(&mut self, words: &mut [(u64, u32)]) -> Result<(), SourceError> {
        self.memory
            .read_scattered_32(words)
            .map_err(|e| transfer_error(e, true))
    }
}

fn read_error(error: impl std::error::Error + 'static) -> SourceError {
    transfer_error(error, false)
}

fn transfer_error(error: impl std::error::Error + 'static, cmsis_batch: bool) -> SourceError {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(err) = cause {
        // CMSIS-DAP packet errors can invalidate the USB command stream.
        // Opening another MEM-AP on that handle cannot resynchronize it.
        // Target WAIT/FAULT are DAP errors and still allow word isolation.
        if cmsis_batch
            && matches!(
                err.downcast_ref::<DebugProbeError>(),
                Some(DebugProbeError::ProbeSpecific(_))
            )
        {
            return SourceError::Disconnected;
        }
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
    fn a_cmsis_packet_failure_stops_the_session_before_word_retries() {
        #[derive(Debug)]
        struct PacketError;
        impl std::fmt::Display for PacketError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bad packet")
            }
        }
        impl std::error::Error for PacketError {}
        impl probe_rs::probe::ProbeError for PacketError {}
        let failure = || ArmError::Probe(DebugProbeError::from(PacketError));
        assert_eq!(transfer_error(failure(), true), SourceError::Disconnected);
        assert!(matches!(read_error(failure()), SourceError::Failed(_)));
        assert!(matches!(
            transfer_error(ArmError::OutOfBounds, true),
            SourceError::Failed(_)
        ));
    }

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
