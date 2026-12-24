//! One live publication per owner. Never hold the status lock while doing I/O.
use super::{Error, Identity, Memory, Ram, Session, SourceError};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use verlet_firmware::swd::wire;

const PERIOD: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_millis(100);

/// Session-local evidence. A missed health check invalidates old edits even
/// when the same firmware and boot return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareIdentity {
    pub build_id: [u8; 20],
    /// Zero means the board cannot distinguish boots. Such a session is read-only for SWD v2.
    pub boot_id: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Matched,
    Unavailable,
    Restarted,
    WrongFirmware,
    Disconnected,
}

#[derive(Clone, Copy, Debug)]
pub struct FirmwareStatus {
    pub expected: Identity,
    pub observed: Option<FirmwareIdentity>,
    pub health: Health,
    pub last_confirmed: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    build_id: [u8; 20],
    boot: u64,
    pulse: u32,
}

impl Block {
    fn advanced(self, previous: Self) -> bool {
        self.build_id == previous.build_id
            && self.boot == previous.boot
            && self.pulse != previous.pulse
    }
}

/// The worker pairs a queued observation with its owner only during dispatch.
#[derive(Clone, Copy)]
pub(crate) struct BootCheck<'a> {
    pub session: &'a Session,
    pub expected: FirmwareIdentity,
}

impl Identity {
    pub(super) fn accessible(self, ram: &Ram) -> bool {
        self.address.is_multiple_of(4)
            && (0..wire::IDENTITY_WORDS).all(|i| {
                self.address
                    .checked_add((i * 4) as u64)
                    .is_some_and(|a| ram.contains_word(a))
            })
    }

    fn read(self, memory: &mut dyn Memory) -> Result<Block, SourceError> {
        self.publication(memory)?
            .ok_or_else(|| SourceError::Gap("firmware identity is not ready".into()))
    }

    fn publication(self, memory: &mut dyn Memory) -> Result<Option<Block>, SourceError> {
        let mut words = [0; wire::IDENTITY_WORDS];
        memory.read(self.address, &mut words)?;
        if words[0] != wire::IDENTITY_MAGIC {
            return Ok(None);
        }
        let mut build_id = [0; 20];
        for (bytes, word) in build_id.as_chunks_mut::<4>().0.iter_mut().zip(&words[4..]) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        Ok(Some(Block {
            build_id,
            boot: u64::from(words[2]) | (u64::from(words[3]) << 32),
            pulse: words[1],
        }))
    }

    pub(crate) fn check(
        self,
        memory: &mut dyn Memory,
        check: BootCheck<'_>,
    ) -> Result<(), SourceError> {
        let BootCheck { session, expected } = check;
        let monitor = session
            .probe
            .as_ref()
            .and_then(|p| p.monitor.as_ref())
            .ok_or(SourceError::Disconnected)?;
        let block = self.read(memory).inspect_err(|_| {
            // Retire old edit tokens even if the next pulse has the same boot.
            monitor.update(None, Instant::now());
        })?;
        if self.build_id != block.build_id
            || expected.build_id != block.build_id
            || expected.boot_id != block.boot
        {
            monitor.update(Some(block), Instant::now());
            return Err(SourceError::Disconnected);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct State {
    status: FirmwareStatus,
    previous: Option<Block>,
    next: Instant,
}

#[derive(Debug)]
pub(super) struct Monitor {
    pub expected: Identity,
    state: Mutex<State>,
}

impl Monitor {
    pub fn new(expected: Identity) -> Self {
        Self {
            expected,
            state: Mutex::new(State {
                status: FirmwareStatus {
                    expected,
                    observed: None,
                    health: Health::Unavailable,
                    last_confirmed: None,
                },
                previous: None,
                next: Instant::now(),
            }),
        }
    }

    pub fn attach(
        &self,
        device: &mut dyn super::MemoryDevice,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), Error> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut previous: Option<Block> = None;
        let mut published = false;
        loop {
            if cancelled() {
                return Err(Error::Source(SourceError::Disconnected));
            }
            let sample = device
                .open()
                .and_then(|mut memory| self.expected.publication(&mut *memory));
            if matches!(sample, Err(SourceError::Disconnected)) {
                return Err(Error::Source(SourceError::Disconnected));
            }
            let block = sample.as_ref().copied().ok().flatten();
            published |= block.is_some();
            match self.update(block, Instant::now()) {
                Health::WrongFirmware => return Err(Error::ArtifactMismatch),
                Health::Matched => return Ok(()),
                _ if Instant::now() >= deadline => {
                    return Err(self.timeout(previous, sample, published));
                }
                _ => {
                    previous = block;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    fn timeout(
        &self,
        previous: Option<Block>,
        sample: Result<Option<Block>, SourceError>,
        published: bool,
    ) -> Error {
        match (previous, sample) {
            (_, Err(cause)) => Error::IdentityRead {
                address: self.expected.address,
                cause,
            },
            (_, Ok(None)) if !published => Error::IdentityNotPublished,
            (Some(a), Ok(Some(b))) if a == b && b.build_id == self.expected.build_id => {
                Error::HeartbeatStalled
            }
            _ => Error::IdentityUnavailable,
        }
    }

    fn update(&self, block: Option<Block>, now: Instant) -> Health {
        let mut state = self.state.lock().expect("firmware status");
        if matches!(
            state.status.health,
            Health::WrongFirmware | Health::Restarted
        ) {
            return state.status.health;
        }
        let previous = std::mem::replace(&mut state.previous, block);
        let status = &mut state.status;
        let health = match block {
            Some(b) if status.observed.is_some_and(|id| id.build_id != b.build_id) => {
                Health::WrongFirmware
            }
            Some(b) if status.observed.is_some_and(|id| id.boot_id != b.boot) => Health::Restarted,
            Some(b) if previous.is_some_and(|old| b.advanced(old)) => {
                if b.build_id != self.expected.build_id {
                    Health::WrongFirmware
                } else {
                    status.observed.get_or_insert(FirmwareIdentity {
                        build_id: b.build_id,
                        boot_id: b.boot,
                        generation: 0,
                    });
                    status.last_confirmed = Some(now);
                    Health::Matched
                }
            }
            _ => {
                if status.health == Health::Matched
                    && let Some(id) = &mut status.observed
                {
                    id.generation += 1;
                }
                Health::Unavailable
            }
        };
        status.health = health;
        state.next = now
            + if health == Health::Matched {
                PERIOD
            } else {
                RETRY
            };
        health
    }
}

impl Session {
    /// Last confirmed evidence and current health, including after retirement.
    pub fn firmware_status(&self) -> Option<FirmwareStatus> {
        let monitor = self.probe.as_ref()?.monitor.as_ref()?;
        let mut status = monitor.state.lock().expect("firmware status").status;
        if matches!(status.health, Health::Matched | Health::Unavailable)
            && self.shared.check_open().is_err()
        {
            status.health = Health::Disconnected;
        }
        Some(status)
    }

    /// Only currently verified attachments supply evidence for new work.
    pub fn firmware_identity(&self) -> Option<FirmwareIdentity> {
        let status = self.firmware_status()?;
        status.observed.filter(|_| status.health == Health::Matched)
    }

    pub(crate) fn note_restart(&self) {
        if let Some(monitor) = self.probe.as_ref().and_then(|c| c.monitor.as_ref()) {
            monitor.state.lock().expect("firmware status").status.health = Health::Restarted;
        }
    }

    /// Retire edit evidence after a halt at the reset vector. RAM still holds
    /// the old identity block, but no pulse can confirm it.
    pub(crate) fn suspend_identity(&self) {
        if let Some(monitor) = self.probe.as_ref().and_then(|c| c.monitor.as_ref()) {
            monitor.update(None, Instant::now());
        }
    }

    pub(crate) fn identity_suspended(&self) -> bool {
        self.probe
            .as_ref()
            .and_then(|p| p.monitor.as_ref())
            .is_some_and(|m| {
                m.state.lock().expect("firmware status").status.health != Health::Matched
            })
    }

    pub(crate) fn health_delay(&self) -> Option<Duration> {
        let monitor = self.probe.as_ref()?.monitor.as_ref()?;
        Some(
            monitor
                .state
                .lock()
                .expect("firmware status")
                .next
                .saturating_duration_since(Instant::now()),
        )
    }

    pub(crate) fn check_health(&self, memory: &mut dyn Memory) -> Result<(), SourceError> {
        let monitor = self
            .probe
            .as_ref()
            .and_then(|p| p.monitor.as_ref())
            .expect("scheduled health check");
        let result = monitor.expected.read(memory);
        let health = monitor.update(result.as_ref().ok().copied(), Instant::now());
        if matches!(health, Health::WrongFirmware | Health::Restarted)
            || matches!(result, Err(SourceError::Disconnected))
        {
            self.shared.disconnect();
            return Err(SourceError::Disconnected);
        }
        result.map(|_| ())
    }
}

#[cfg(test)]
mod tests;
