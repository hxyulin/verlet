//! Both attachment strategies lend the same memory port to the reader.

use super::diagnostics::Reads;
use std::fs::{File, TryLockError};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use web_time::Instant;

use probe_rs::architecture::arm::{
    ArmDebugInterface, ArmError, FullyQualifiedApAddress, dp::DpAddress,
    memory::ArmMemoryInterface, sequences::ArmDebugSequence,
};
use probe_rs::config::{DebugSequence, Target};
use probe_rs::probe::{DebugProbeError, Probe};
use probe_rs::{CoreType, Permissions, Session};

use super::board::{self, Action, BoardError, CoreState};
use super::{AttachMode, Error, Memory, MemoryDevice, ProbeSelector, SourceError, failed};

// Claim before opening. Never hold this lock during USB or session teardown.
// A physical probe adds a lock file, which excludes other processes.
static OPEN: Mutex<Vec<(ProbeSelector, Option<File>)>> = Mutex::new(Vec::new());

pub(super) struct Lease(ProbeSelector);

impl Lease {
    pub(super) fn reserve(selector: &ProbeSelector) -> Result<Self, Error> {
        let mut open = OPEN.lock().map_err(|_| failed("probe registry poisoned"))?;
        if open.iter().any(|(held, _)| held == selector) {
            return Err(Error::ProbeBusy);
        }
        open.push((selector.clone(), None));
        Ok(Self(selector.clone()))
    }

    pub(super) fn selector(&self) -> &ProbeSelector {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        OPEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(held, _)| held != &self.0);
    }
}

/// Extend a reserved lease to every process of this user. Reopening the same
/// probe under one lease keeps the first lock. The OS releases it on a crash.
pub(super) fn exclude_processes(selector: &ProbeSelector) -> Result<(), Error> {
    exclude_in(&lock_directory().map_err(lock_error)?, selector)
}

fn exclude_in(directory: &Path, selector: &ProbeSelector) -> Result<(), Error> {
    let poisoned = |_| failed("probe registry poisoned");
    let entry = |open: &[(ProbeSelector, Option<File>)]| {
        open.iter()
            .position(|(held, _)| held == selector)
            .ok_or_else(|| failed("probe opened without a lease"))
    };
    {
        let open = OPEN.lock().map_err(poisoned)?;
        if open[entry(&open)?].1.is_some() {
            return Ok(());
        }
    }
    let file = lock_file(directory, selector)?;
    let mut open = OPEN.lock().map_err(poisoned)?;
    let index = entry(&open)?;
    open[index].1 = Some(file);
    Ok(())
}

/// The process that last took this probe. Only meaningful while it is busy.
pub(super) fn holder(selector: &ProbeSelector) -> Option<u32> {
    let mut text = String::new();
    File::open(lock_path(&lock_directory().ok()?, selector))
        .ok()?
        .take(16)
        .read_to_string(&mut text)
        .ok()?;
    text.trim().parse().ok()
}

fn lock_error(error: io::Error) -> Error {
    failed(format!(
        "cannot reserve the probe across processes: {error}"
    ))
}

/// Ignore TMPDIR and XDG overrides. A Nix shell, the desktop and the daemon
/// must all agree on this path.
fn lock_directory() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Verlet"));
    #[cfg(not(windows))]
    let base = std::env::home_dir().map(|home| home.join(".local/state/verlet"));
    let dir = base
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?
        .join("probes");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn lock_path(directory: &Path, selector: &ProbeSelector) -> PathBuf {
    let mut name = String::new();
    for byte in selector.to_string().bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' {
            name.push(byte.into());
        } else {
            name.push_str(&format!("_{byte:02x}"));
        }
    }
    directory.join(name + ".lock")
}

/// Never delete a lock file. A process could then lock the removed file while
/// another locks its replacement.
fn lock_file(directory: &Path, selector: &ProbeSelector) -> Result<File, Error> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(directory, selector))
        .map_err(lock_error)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(Error::ProbeBusy),
        Err(TryLockError::Error(error)) => return Err(lock_error(error)),
    }
    // The process ID only improves the message for a busy probe.
    let _ = file
        .set_len(0)
        .and_then(|()| file.rewind())
        .and_then(|()| write!(file, "{}", std::process::id()));
    Ok(file)
}

/// Open the Arm memory port without a core debug session.
pub(super) fn mem_ap(
    mut probe: Probe,
    sequence: Arc<dyn ArmDebugSequence>,
) -> Result<Box<dyn ArmDebugInterface>, Error> {
    probe.attach_to_unspecified().map_err(failed)?;
    let mut interface =
        probe
            .try_into_arm_debug_interface(sequence)
            .map_err(|(mut probe, error)| {
                let _ = probe.detach();
                failed(error)
            })?;
    if let Err(error) = interface.select_debug_port(DpAddress::Default) {
        let _ = interface.close().detach();
        return Err(failed(error));
    }
    Ok(interface)
}

enum Backend {
    MemAp(Box<dyn ArmDebugInterface>),
    Debug(Box<Session>),
}

type Reconnect = Box<dyn Fn(&ProbeSelector) -> Result<Probe, Error> + Send>;

/// One open attachment and the lease that covers it.
pub(crate) struct Link {
    backend: Option<Backend>,
    reconnect: Option<Reconnect>,
    port: FullyQualifiedApAddress,
    pub(super) scatter: bool,
    pub(super) reads: Arc<Mutex<Reads>>,
    sequence: Arc<dyn ArmDebugSequence>,
    core: CoreType,
    // Present until `into_lease` moves it out.
    lease: Option<Lease>,
    // FakeProbe ignores stores and panics for subword writes. Keep a simulated
    // board for that backend only, including across memory port reopens.
    #[cfg(feature = "mock")]
    pub(super) simulated: Option<Box<board::Simulated>>,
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
        let scatter = cfg!(verlet_probe_batch)
            && Probe::try_into::<probe_rs::probe::cmsisdap::CmsisDap>(&mut probe).is_some();
        #[cfg(feature = "mock")]
        let simulated = Probe::try_into::<probe_rs::probe::fake_probe::FakeProbe>(&mut probe)
            .map(|_| Box::new(board::Simulated::new(&target, mode == AttachMode::Debug)));
        let DebugSequence::Arm(sequence) = target.debug_sequence.clone() else {
            return Err(Error::InvalidMetadata("Arm debug sequence"));
        };
        let core = target.cores[0].core_type;
        let backend = match mode {
            AttachMode::MemAp => Backend::MemAp(mem_ap(probe, Arc::clone(&sequence))?),
            AttachMode::Debug => Backend::Debug(Box::new(
                probe
                    .attach(target, Permissions::default())
                    .map_err(failed)?,
            )),
        };
        Ok(Self {
            backend: Some(backend),
            reconnect: None,
            port: FullyQualifiedApAddress::v1_with_default_dp(ap),
            scatter,
            reads: Arc::default(),
            sequence,
            core,
            lease: Some(lease),
            #[cfg(feature = "mock")]
            simulated,
        })
    }

    /// Retain the original opener only for an unambiguous managed MEM-AP.
    pub(super) fn allow_reopen(
        &mut self,
        khz: u32,
        open: impl Fn(&ProbeSelector) -> Result<Probe, Error> + Send + 'static,
    ) {
        if matches!(self.backend, Some(Backend::MemAp(_)))
            && self
                .lease
                .as_ref()
                .and_then(|lease| lease.selector().serial_number())
                .is_some()
        {
            self.reconnect = Some(Box::new(move |selector| {
                let mut probe = open(selector)?;
                probe
                    .select_protocol(probe_rs::probe::WireProtocol::Swd)
                    .map_err(failed)?;
                if probe.set_speed(khz).map_err(failed)? != khz {
                    return Err(failed("probe clock changed"));
                }
                Ok(probe)
            }));
        }
    }

    /// Close the interface and keep the probe reserved for its next use.
    /// A simulated board has no probe to reuse, so this refuses it.
    pub(super) fn into_lease(mut self) -> Option<Lease> {
        #[cfg(feature = "mock")]
        if self.simulated.is_some() {
            return None;
        }
        self.lease.take()
    }
}

impl MemoryDevice for Link {
    fn can_reopen(&self) -> bool {
        self.reconnect.is_some()
    }

    fn reopen(&mut self) -> Result<(), Error> {
        // Keep the lease, chip sequence, AP address and read counters in place.
        self.close_backend();
        let open = self.reconnect.as_ref().expect("managed MEM-AP");
        let probe = open(self.lease.as_ref().expect("live lease").selector())?;
        self.backend = Some(Backend::MemAp(mem_ap(probe, Arc::clone(&self.sequence))?));
        Ok(())
    }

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
            reads: &self.reads,
            #[cfg(feature = "mock")]
            simulated: self.simulated.as_deref_mut(),
            #[cfg(verlet_probe_batch)]
            cmsis_dap: self.scatter,
        }))
    }

    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        #[cfg(feature = "mock")]
        if let Some(board) = &mut self.simulated {
            return Ok(board.execute(action));
        }
        let closed = || BoardError::Access("the probe is closed".into());
        let mut memory = match self.backend.as_mut().ok_or_else(closed)? {
            Backend::MemAp(interface) => interface.memory_interface(&self.port),
            Backend::Debug(session) => session
                .get_arm_interface()
                .and_then(|interface| interface.memory_interface(&self.port)),
        }
        .map_err(|e| BoardError::Access(board::chain(&e)))?;
        board::execute(&mut *memory, &*self.sequence, self.core, action)
    }

    #[cfg(feature = "mock")]
    fn simulated(&mut self) -> Option<&mut board::Simulated> {
        self.simulated.as_deref_mut()
    }
}

/// A configured memory port that borrows its link.
struct Port<'link> {
    reads: &'link Mutex<Reads>,
    memory: Box<dyn ArmMemoryInterface + 'link>,
    #[cfg(verlet_probe_batch)]
    cmsis_dap: bool,
    #[cfg(feature = "mock")]
    simulated: Option<&'link mut board::Simulated>,
}

impl Memory for Port<'_> {
    fn write(&mut self, address: u64, value: &crate::Value) -> Result<(), SourceError> {
        use crate::Value;
        let (bits, width) = match *value {
            Value::Bool(v) => (u32::from(v), 1),
            Value::U8(v) => (u32::from(v), 1),
            Value::I8(v) => (u32::from(v.cast_unsigned()), 1),
            Value::U16(v) => (u32::from(v), 2),
            Value::I16(v) => (u32::from(v.cast_unsigned()), 2),
            Value::U32(v) => (v, 4),
            Value::I32(v) => (v.cast_unsigned(), 4),
            Value::F32(v) => (v.to_bits(), 4),
            _ => return Err(SourceError::Failed("unsupported RAM value".into())),
        };
        #[cfg(feature = "mock")]
        if let Some(board) = &mut self.simulated {
            return board.store(address, bits, width);
        }
        match width {
            1 => self.memory.write_8(address, &[bits as u8]),
            2 => self.memory.write_16(address, &[bits as u16]),
            _ => self.memory.write_32(address, &[bits]),
        }
        .map_err(read_error)?;
        self.memory.flush().map_err(read_error)
    }

    fn read_narrow(
        &mut self,
        address: u64,
        width: super::inspection::RegisterWidth,
    ) -> Result<u32, SourceError> {
        use super::inspection::RegisterWidth;
        #[cfg(feature = "mock")]
        if let Some(board) = &self.simulated {
            return Ok(board.narrow(address, width));
        }
        match width {
            RegisterWidth::Byte => self.memory.read_word_8(address).map(u32::from),
            RegisterWidth::Half => self.memory.read_word_16(address).map(u32::from),
            RegisterWidth::Word => self.memory.read_word_32(address),
        }
        .map_err(read_error)
    }

    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        let start = Instant::now();
        #[cfg(verlet_probe_batch)]
        let result = if self.cmsis_dap && words.len() > 1 {
            self.memory
                .read_independent_32(address, words)
                .map_err(|e| transfer_error(e, true))
        } else {
            self.memory.read_32(address, words).map_err(read_error)
        };
        #[cfg(not(verlet_probe_batch))]
        let result = self.memory.read_32(address, words).map_err(read_error);
        self.finish_read(start, words.len(), result)?;
        #[cfg(feature = "mock")]
        if let Some(board) = &self.simulated {
            board.fill(address, words);
        }
        Ok(())
    }

    #[cfg(verlet_probe_batch)]
    fn read_scattered(&mut self, words: &mut [(u64, u32)]) -> Result<(), SourceError> {
        #[cfg(feature = "mock")]
        if self.simulated.is_some() {
            for (address, value) in words {
                *value = self.read_word(*address)?;
            }
            return Ok(());
        }
        let start = Instant::now();
        let result = self
            .memory
            .read_scattered_32(words)
            .map_err(|e| transfer_error(e, true));
        self.finish_read(start, words.len(), result)
    }
}

impl Port<'_> {
    fn finish_read(
        &self,
        start: Instant,
        words: usize,
        result: Result<(), SourceError>,
    ) -> Result<(), SourceError> {
        let end = Instant::now();
        self.reads.lock().expect("probe counters poisoned").record(
            start,
            end,
            words,
            result.is_ok(),
        );
        result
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
        if matches!(
            err.downcast_ref::<ArmError>(),
            Some(
                ArmError::OutOfBounds
                    | ArmError::AddressOutOf32BitAddressSpace
                    | ArmError::MemoryNotAligned(_)
                    | ArmError::UnsupportedTransferWidth(_)
                    | ArmError::MissingPermissions(_)
                    | ArmError::ApDoesNotExist(_)
                    | ArmError::WrongApVersion
                    | ArmError::WrongApType
            )
        ) {
            return SourceError::Permanent(error.to_string());
        }
        cause = err.source();
    }
    SourceError::Failed(error.to_string())
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close_backend();
    }
}

impl Link {
    fn close_backend(&mut self) {
        // A full Session owns its own shutdown sequence.
        if let Some(Backend::MemAp(interface)) = self.backend.take() {
            let _ = interface.close().detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK_CHILD: &str = "VERLET_TEST_LOCK_DIRECTORY";

    #[test]
    fn a_second_process_cannot_take_a_locked_probe() {
        let selector: ProbeSelector = "1366:0101:lock/../test".parse().unwrap();
        // The parent below runs this same test again as the competing process.
        if let Some(directory) = std::env::var_os(LOCK_CHILD) {
            let result = lock_file(Path::new(&directory), &selector);
            std::process::exit(match result {
                Ok(_) => 10,
                Err(Error::ProbeBusy) => 11,
                Err(_) => 12,
            });
        }
        let directory =
            std::env::temp_dir().join(format!("verlet-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let compete = || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "probe::link::tests::a_second_process_cannot_take_a_locked_probe",
                ])
                .env(LOCK_CHILD, &directory)
                .output()
                .unwrap()
                .status
                .code()
        };
        let path = lock_path(&directory, &selector);
        assert_eq!(path.parent(), Some(directory.as_path()));
        let held = lock_file(&directory, &selector).unwrap();
        assert_eq!(compete(), Some(11));
        #[cfg(unix)]
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        drop(held);
        // A leftover file without a lock never blocks the next owner.
        assert!(path.exists());
        assert_eq!(compete(), Some(10));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_lease_keeps_one_lock_across_reopens_and_releases_it() {
        let selector: ProbeSelector = "1366:0101:lock-reopen".parse().unwrap();
        let directory = std::env::temp_dir().join(format!("verlet-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        assert!(exclude_in(&directory, &selector).is_err(), "needs a lease");
        let lease = Lease::reserve(&selector).unwrap();
        exclude_in(&directory, &selector).unwrap();
        exclude_in(&directory, &selector).unwrap();
        assert_eq!(
            lock_file(&directory, &selector).unwrap_err(),
            Error::ProbeBusy
        );
        drop(lease);
        lock_file(&directory, &selector).unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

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
            SourceError::Permanent(_)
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
            SourceError::Permanent(_)
        ));
    }
}
