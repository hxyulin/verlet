//! A single producer retains a bounded suffix for independent readers.

use crate::CONSOLE_HISTORY_BYTES;

/// A contiguous slice of console bytes within one attachment.
#[derive(Debug, PartialEq, Eq)]
pub struct ConsoleChunk {
    /// Absolute byte offset. A jump past the requested cursor means bytes expired.
    pub offset: u64,
    /// Empty at the tail. Pass offset plus length on the next poll.
    pub bytes: Vec<u8>,
}

pub(crate) type History = crate::history::retained::History<u8, CONSOLE_HISTORY_BYTES>;
impl History {
    pub fn read(&self, cursor: u64, limit: usize) -> Option<ConsoleChunk> {
        let page = self.page(Some(cursor), limit, ())?;
        Some(ConsoleChunk {
            offset: page.position,
            bytes: page.events,
        })
    }
}
