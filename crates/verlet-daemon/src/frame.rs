//! One message per frame: a little-endian u32 length, then the Protobuf bytes.

use std::io;

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest request a client may send. A layout of 4,096 signals fits.
pub const MAX_REQUEST: usize = 1024 * 1024;
/// Largest message the daemon may send, as for one recorded frame.
pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// `None` at a clean end of the stream, between two frames.
pub async fn read<M: Message + Default>(
    stream: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Option<M>> {
    let mut length = [0; 4];
    let n = stream.read(&mut length).await?;
    if n == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut length[n..]).await?;
    let length = u32::from_le_bytes(length) as usize;
    if length > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    M::decode(bytes.as_slice())
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

pub async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Message,
    limit: usize,
) -> io::Result<()> {
    let length = message.encoded_len();
    if length > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(length + 4);
    bytes.extend_from_slice(&(length as u32).to_le_bytes());
    message
        .encode(&mut bytes)
        .expect("a vector grows to fit the message");
    stream.write_all(&bytes).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_eof_between_frames_is_clean() {
        let bytes = [1, 0, 0, 0, 0];
        for n in 0..bytes.len() {
            let result = read::<crate::pb::Hello>(&mut &bytes[..n], MAX_REQUEST).await;
            if n == 0 {
                assert!(result.unwrap().is_none());
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            }
        }
    }
}
