//! One managed worker owns the probe and the only outstanding request.
//! A transport failure never causes a second submission.
use super::{Memory, Ram};
use crate::{CallError, SourceError, Value};
use std::time::{Duration, Instant};
use verlet_firmware::swd::wire::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Port {
    pub mailbox: u64,
    pub slot: u64,
    pub key: u32,
}

fn failure(error: SourceError) -> CallError {
    match error {
        SourceError::Disconnected => CallError::Disconnected,
        _ => CallError::Failed(error.to_string()),
    }
}

impl Port {
    pub(super) fn accessible(self, ram: &Ram) -> bool {
        (0..3).all(|i| ram.contains_word(self.slot + 4 * i))
            && (0..WORDS).all(|i| ram.contains_word(self.address(i)))
            && ram.writable(self.mailbox, (WORDS * 4) as u64)
    }

    pub(super) fn overlaps(self, address: u64, width: u64) -> bool {
        let overlaps = |start, bytes| address < start + bytes && start < address + width;
        overlaps(self.mailbox, (WORDS * 4) as u64) || overlaps(self.slot, 12)
    }

    fn address(self, word: usize) -> u64 {
        self.mailbox + 4 * word as u64
    }

    pub(crate) fn apply(
        self,
        memory: &mut dyn Memory,
        expected: f32,
        value: f32,
    ) -> Result<(), CallError> {
        let mut header = [0; 3];
        memory.read(self.mailbox, &mut header).map_err(failure)?;
        if header[READY] != MAGIC {
            return Err(CallError::Rejected(
                "SDK mailbox not ready or wrong image".into(),
            ));
        }
        if header[SUBMIT] != header[ACK] {
            return Err(CallError::Rejected(
                "previous SDK request still pending".into(),
            ));
        }
        let mut slot = [0; 3];
        memory.read(self.slot, &mut slot).map_err(failure)?;
        let [active, revision, key] = slot;
        if key != self.key || active != expected.to_bits() {
            return Err(CallError::Rejected(
                "SDK parameter identity or baseline changed".into(),
            ));
        }

        // Zero is the startup state. A reset cannot acknowledge a nonzero request.
        let id = header[ACK].wrapping_add(1).max(1);
        for (word, bits) in [
            (KEY, key),
            (EXPECT, active),
            (REVISION, revision),
            (VALUE, value.to_bits()),
            (SUBMIT, id),
        ] {
            memory
                .write(self.address(word), &Value::U32(bits))
                .map_err(failure)?;
        }

        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            if memory.read_word(self.address(ACK)).map_err(failure)? == id {
                break;
            }
            if Instant::now() >= deadline {
                return Err(CallError::Failed(
                    "no SDK acknowledgement within 100 ms".into(),
                ));
            }
            std::thread::sleep(Duration::from_micros(250));
        }
        let mut reply = [0; WORDS];
        memory.read(self.mailbox, &mut reply).map_err(failure)?;
        if reply[READY] != MAGIC
            || reply[ACK] != id
            || reply[SUBMIT] != id
            || reply[KEY] != key
            || reply[EXPECT] != active
        {
            return Err(CallError::Failed("SDK reply changed during read".into()));
        }
        match outcome(reply[STATUS]) {
            Some(Ok(()))
                if reply[VALUE] == value.to_bits()
                    && reply[REVISION] == revision.wrapping_add(1) =>
            {
                Ok(())
            }
            Some(Err(reason)) => Err(CallError::Rejected(format!(
                "{reason} at tick {}",
                reply[TICK]
            ))),
            _ => Err(CallError::Failed("inconsistent SDK acknowledgement".into())),
        }
    }
}

#[cfg(all(test, feature = "elf"))]
mod tests;
