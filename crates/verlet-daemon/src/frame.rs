//! One message per frame: a little-endian u32 length, then the Protobuf bytes.

use std::io;

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use verlet_wire::session::{MAX_MESSAGE, MAX_REQUEST};

/// `None` at a clean end of the stream, between two frames.
pub async fn read<M: Message + Default>(
    stream: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Option<M>> {
    let Some(bytes) = read_bytes(stream, limit).await? else {
        return Ok(None);
    };
    M::decode(bytes.as_slice())
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

/// As [`read`], without decoding the message.
pub async fn read_bytes(
    stream: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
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
    Ok(Some(bytes))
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

/// As [`write`], for an encoded message.
pub async fn write_bytes(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &[u8],
    limit: usize,
) -> io::Result<()> {
    if message.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(message.len() + 4);
    bytes.extend_from_slice(&(message.len() as u32).to_le_bytes());
    bytes.extend_from_slice(message);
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
