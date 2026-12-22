//! Incremental console decoding shared by the CLI and desktop. Feed one
//! stream per up channel and create a new decoder after a discontinuity.

use defmt_decoder::{DecodeError, StreamDecoder};
use std::fmt;

/// Carries at most three unfinished UTF-8 bytes between chunks.
#[derive(Default)]
pub struct Text(Vec<u8>);

impl Text {
    pub fn pending(&self) -> usize {
        self.0.len()
    }

    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        let mut len = self.0.len();
        if let Some(last) = self.0.utf8_chunks().last()
            && !last.invalid().is_empty()
            && std::str::from_utf8(last.invalid()).is_err_and(|e| e.error_len().is_none())
        {
            len -= last.invalid().len();
        }
        let text = String::from_utf8_lossy(&self.0[..len]).into_owned();
        self.0.drain(..len);
        text
    }

    pub fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.0)).into_owned()
    }
}

/// The running firmware's defmt metadata. A table can serve many readers.
pub struct Table(defmt_decoder::Table);

impl Table {
    pub fn parse(image: &[u8]) -> Result<Option<Self>, String> {
        defmt_decoder::Table::parse(image)
            .map(|table| table.map(Self))
            .map_err(|e| format!("invalid defmt table: {e}"))
    }

    pub fn decoder(&self) -> Decoder<'_> {
        Decoder {
            stream: self.0.new_stream_decoder(),
            recover: self.0.encoding().can_recover(),
            pending: 0,
        }
    }
}

pub struct Decoder<'a> {
    stream: Box<dyn StreamDecoder + Send + Sync + 'a>,
    recover: bool,
    pending: usize,
}

pub struct Log {
    pub level: Option<&'static str>,
    pub timestamp: Option<String>,
    pub message: String,
}

impl fmt::Display for Log {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(time) = &self.timestamp {
            write!(f, "{time} ")?;
        }
        if let Some(level) = self.level {
            write!(f, "{} ", level.to_ascii_uppercase())?;
        }
        f.write_str(&self.message)
    }
}

impl Decoder<'_> {
    /// A missing entry marks one malformed, recoverable rzCOBS frame.
    /// Raw defmt has no framing and cannot recover after damage.
    pub fn push(&mut self, bytes: &[u8]) -> impl Iterator<Item = Result<Option<Log>, String>> + '_ {
        let len = bytes.len();
        self.pending += len;
        self.stream.received(bytes);
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let result = match self.stream.decode() {
                Ok(frame) => Ok(Some(Log {
                    level: frame.level().map(|l| l.as_str()),
                    timestamp: frame.display_timestamp().map(|t| t.to_string()),
                    message: frame.display_message().to_string(),
                })),
                Err(DecodeError::UnexpectedEof) => {
                    done = true;
                    return (self.pending > 1024 * 1024).then(|| {
                        Err("no complete defmt frame in 1 MiB; check channel and ELF".into())
                    });
                }
                Err(DecodeError::Malformed) if self.recover => Ok(None),
                Err(DecodeError::Malformed) => {
                    done = true;
                    Err("malformed raw defmt frame; cannot resynchronize".into())
                }
            };
            self.pending = len;
            Some(result)
        })
    }
}
