//! A single producer retains a bounded suffix for independent readers.
use std::collections::VecDeque;

use crate::CONSOLE_HISTORY_BYTES;

/// A contiguous slice of console bytes within one attachment.
#[derive(Debug, PartialEq, Eq)]
pub struct ConsoleChunk {
    /// Absolute byte offset. A jump past the requested cursor means bytes expired.
    pub offset: u64,
    /// Empty at the tail. Pass offset plus length on the next poll.
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct History {
    bytes: VecDeque<u8>,
    end: u64,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("retained", &self.bytes.len())
            .field("end", &self.end)
            .finish()
    }
}

impl History {
    pub fn end(&self) -> u64 {
        self.end
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.end += bytes.len() as u64;
        let bytes = &bytes[bytes.len().saturating_sub(CONSOLE_HISTORY_BYTES)..];
        let discard = (self.bytes.len() + bytes.len()).saturating_sub(CONSOLE_HISTORY_BYTES);
        self.bytes.drain(..discard);
        self.bytes.extend(bytes);
    }

    pub fn read(&self, cursor: u64, limit: usize) -> Option<ConsoleChunk> {
        if cursor > self.end() {
            return None;
        }
        let first = self.end - self.bytes.len() as u64;
        let offset = cursor.max(first);
        let bytes = self
            .bytes
            .range((offset - first) as usize..)
            .take(limit)
            .copied()
            .collect();
        Some(ConsoleChunk { offset, bytes })
    }
}
