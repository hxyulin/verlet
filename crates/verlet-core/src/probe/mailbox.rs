//! One managed worker owns the probe and the only outstanding request.
//! A transport failure never causes a second submission.
use super::{BootCheck, Identity, Memory, Ram};
use crate::{CallError, CapabilityId, Error, Operation, Session, SourceError, Value};
use std::time::{Duration, Instant};
use verlet_firmware::swd::wire::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Port {
    pub mailbox: u64,
    pub slot: u64,
    pub key: u32,
    pub identity: Option<Identity>,
}

struct State {
    ack: u32,
    active: u32,
    revision: u32,
}

#[derive(Debug, PartialEq)]
pub(crate) enum ApplyError {
    Unsent(SourceError),
    Submitted(CallError),
    StaleBoot,
}

impl ApplyError {
    pub(crate) fn into_error(self, id: CapabilityId, session: &Session) -> Error {
        let cause = match self {
            Self::Unsent(error) => return Error::Source(error),
            Self::Submitted(cause) => cause,
            Self::StaleBoot => {
                session.note_restart();
                CallError::Rejected("SDK firmware rejected stale boot".into())
            }
        };
        Error::Call {
            id,
            operation: Operation::Write,
            cause,
        }
    }
}

impl From<CallError> for ApplyError {
    fn from(error: CallError) -> Self {
        Self::Submitted(error)
    }
}

fn failure(error: SourceError) -> CallError {
    match error {
        SourceError::Disconnected => CallError::Disconnected,
        _ => CallError::Failed(error.to_string()),
    }
}

impl Port {
    fn words(self) -> usize {
        if self.identity.is_some() {
            WORDS_V2
        } else {
            WORDS
        }
    }

    fn magic(self) -> u32 {
        if self.identity.is_some() {
            MAGIC_V2
        } else {
            MAGIC
        }
    }

    pub(super) fn accessible(self, ram: &Ram) -> bool {
        (0..3).all(|i| ram.contains_word(self.slot + 4 * i))
            && (0..self.words()).all(|i| ram.contains_word(self.address(i)))
            && ram.writable(self.mailbox, (self.words() * 4) as u64)
            && self
                .identity
                .is_none_or(|identity| identity.accessible(ram))
    }

    pub(super) fn overlaps(self, address: u64, width: u64) -> bool {
        let overlaps = |start, bytes| address < start + bytes && start < address + width;
        overlaps(self.mailbox, (self.words() * 4) as u64)
            || overlaps(self.slot, 12)
            || self
                .identity
                .is_some_and(|identity| overlaps(identity.address, (IDENTITY_WORDS * 4) as u64))
    }

    fn address(self, word: usize) -> u64 {
        self.mailbox + 4 * word as u64
    }

    fn state(
        self,
        memory: &mut dyn Memory,
        firmware: Option<BootCheck<'_>>,
    ) -> Result<State, SourceError> {
        let checked = match (self.identity, firmware) {
            (Some(identity), Some(expected)) => {
                identity.check(memory, expected)?;
                Some((identity, expected))
            }
            (None, None) => None,
            _ => {
                return Err(SourceError::Gap(
                    "missing or incompatible SDK boot evidence".into(),
                ));
            }
        };
        let mut header = [0; 3];
        memory.read(self.mailbox, &mut header)?;
        if header[READY] != self.magic() {
            return Err(SourceError::Gap(
                "SDK mailbox not ready or wrong image".into(),
            ));
        }
        if header[SUBMIT] != header[ACK] {
            return Err(SourceError::Gap(
                "previous SDK request still pending".into(),
            ));
        }
        let mut slot = [0; 3];
        memory.read(self.slot, &mut slot)?;
        if let Some((identity, expected)) = checked {
            let mut after = [0; 3];
            memory.read(self.mailbox, &mut after)?;
            identity.check(memory, expected)?;
            if header != after {
                return Err(SourceError::Gap("SDK mailbox changed during read".into()));
            }
        }
        let [active, revision, key] = slot;
        if key != self.key {
            return Err(SourceError::Gap("SDK parameter key changed".into()));
        }
        Ok(State {
            ack: header[ACK],
            active,
            revision,
        })
    }

    pub(crate) fn observe(
        self,
        memory: &mut dyn Memory,
        firmware: BootCheck<'_>,
    ) -> Result<(f32, u32), SourceError> {
        let state = self.state(memory, Some(firmware))?;
        Ok((f32::from_bits(state.active), state.revision))
    }

    pub(crate) fn apply(
        self,
        memory: &mut dyn Memory,
        expected: f32,
        value: f32,
        evidence: Option<(BootCheck<'_>, u32)>,
    ) -> Result<(), ApplyError> {
        // Retain v1's handler rejection semantics for an unavailable mailbox.
        let preflight = |error| match error {
            SourceError::Gap(reason) if self.identity.is_none() => {
                ApplyError::Submitted(CallError::Rejected(reason))
            }
            error => ApplyError::Unsent(error),
        };
        let firmware = evidence.map(|(firmware, _)| firmware);
        let state = self.state(memory, firmware).map_err(preflight)?;
        if state.active != expected.to_bits()
            || evidence.is_some_and(|(check, revision)| {
                check.expected.boot_id == 0 || revision != state.revision
            })
        {
            return Err(preflight(SourceError::Gap(
                "SDK parameter baseline changed or boot unknown".into(),
            )));
        }

        for (word, bits) in [
            (KEY, self.key),
            (EXPECT, state.active),
            (REVISION, state.revision),
            (VALUE, value.to_bits()),
        ] {
            memory
                .write(self.address(word), &Value::U32(bits))
                .map_err(ApplyError::Unsent)?;
        }
        if let (Some(identity), Some(check)) = (self.identity, firmware) {
            for (word, bits) in [
                (BOOT_LO, check.expected.boot_id as u32),
                (BOOT_HI, (check.expected.boot_id >> 32) as u32),
            ] {
                memory
                    .write(self.address(word), &Value::U32(bits))
                    .map_err(ApplyError::Unsent)?;
            }
            // A reset during staging leaves only inert data in the mailbox.
            identity.check(memory, check).map_err(ApplyError::Unsent)?;
        }
        self.submit(memory, state, value, firmware)
    }

    fn submit(
        self,
        memory: &mut dyn Memory,
        state: State,
        value: f32,
        firmware: Option<BootCheck<'_>>,
    ) -> Result<(), ApplyError> {
        // Once the submit store starts, even a failed flush may have reached firmware.
        let id = state.ack.wrapping_add(1).max(1);
        memory
            .write(self.address(SUBMIT), &Value::U32(id))
            .map_err(failure)?;
        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            if memory.read_word(self.address(ACK)).map_err(failure)? == id {
                break;
            }
            if Instant::now() >= deadline {
                return Err(
                    CallError::Failed("no SDK acknowledgement within 100 ms".into()).into(),
                );
            }
            std::thread::sleep(Duration::from_micros(250));
        }
        let mut reply = [0; WORDS_V2];
        memory
            .read(self.mailbox, &mut reply[..self.words()])
            .map_err(failure)?;
        if reply[READY] != self.magic()
            || reply[ACK] != id
            || reply[SUBMIT] != id
            || reply[KEY] != self.key
            || reply[EXPECT] != state.active
            || firmware.is_some_and(|check| {
                check.expected.boot_id
                    != u64::from(reply[BOOT_LO]) | (u64::from(reply[BOOT_HI]) << 32)
            })
        {
            return Err(CallError::Failed("SDK reply changed during read".into()).into());
        }
        if let (Some(identity), Some(firmware)) = (self.identity, firmware) {
            if reply[STATUS] == STALE_BOOT {
                return Err(ApplyError::StaleBoot);
            }
            identity.check(memory, firmware).map_err(failure)?;
        }
        match outcome(reply[STATUS]) {
            Some(Ok(()))
                if reply[VALUE] == value.to_bits()
                    && reply[REVISION] == state.revision.wrapping_add(1) =>
            {
                Ok(())
            }
            Some(Err(reason)) => {
                Err(CallError::Rejected(format!("{reason} at tick {}", reply[TICK])).into())
            }
            _ => Err(CallError::Failed("inconsistent SDK acknowledgement".into()).into()),
        }
    }
}

#[cfg(all(test, feature = "elf"))]
mod tests;
