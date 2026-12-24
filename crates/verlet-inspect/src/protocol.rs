//! Framing and limits of the local endpoint, shared by its client and server.
use crate::{Code, Error, Output, Query};
use serde::{Deserialize, Serialize};
#[cfg(feature = "ipc")]
use std::{io, time::Duration};
#[cfg(feature = "ipc")]
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

#[cfg(feature = "ipc")]
pub const TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(feature = "ipc")]
pub const MAX_REQUEST: usize = 16 * 1024;
pub const MAX_REPLY: usize = 1024 * 1024;
pub const VERSION: &str = "verlet.inspect.v1";

#[derive(Debug, Serialize, Deserialize)]
pub struct Message {
    pub protocol: String,
    #[serde(flatten)]
    pub query: Query,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Reply {
    pub protocol: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Output>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

pub fn invalid() -> Error {
    Error::new(Code::InvalidRequest, "Invalid inspection message")
}

#[cfg(feature = "ipc")]
pub fn timeout() -> Error {
    Error::new(Code::Timeout, "Desktop inspection timed out")
}
pub fn version() -> Error {
    Error::new(Code::UnsupportedVersion, "Expected verlet.inspect.v1")
}
#[cfg(feature = "ipc")]
pub fn internal(error: io::Error) -> Error {
    Error::new(
        Code::Internal,
        &format!("Cannot access local inspection endpoint: {error}"),
    )
}

#[cfg(feature = "ipc")]
pub async fn read_line(
    stream: &mut (impl AsyncRead + Unpin),
    max: usize,
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    BufReader::new(stream.take(max as u64 + 1))
        .read_until(b'\n', &mut bytes)
        .await
        .map_err(internal)?;
    if bytes.len() > max {
        return Err(Error::new(Code::TooLarge, "Inspection message too large"));
    }
    if bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    Ok(bytes)
}
