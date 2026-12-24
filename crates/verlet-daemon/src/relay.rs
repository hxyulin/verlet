//! A raw connection for a gateway that carries another client's messages.
//!
//! The gateway decides which requests to forward and sends them with
//! [`Requests`](crate::relay::Requests). It forwards the bytes from
//! [`Messages`](crate::relay::Messages) without decoding each event.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use verlet_inspect::endpoint;

pub use crate::frame::{MAX_MESSAGE, MAX_REQUEST};
use crate::{Endpoint, frame, pb};

/// Largest `Hello` the daemon reads.
pub const MAX_HELLO: usize = 1024;

/// The sending half of a raw connection.
pub struct Requests {
    writer: Box<dyn AsyncWrite + Send + Unpin>,
}

/// The receiving half of a raw connection.
pub struct Messages {
    reader: Box<dyn AsyncRead + Send + Unpin>,
    length: [u8; 4],
    /// `None` while reading the length.
    body: Option<Vec<u8>>,
    /// Bytes of the length or of the body read so far.
    filled: usize,
}

/// Connect to a running daemon with the endpoint checks of [`crate::Client`].
/// The caller sends the first `Hello` itself.
///
/// # Errors
/// Returns `NotFound` or `ConnectionRefused` if no daemon listens.
pub async fn connect(endpoint: &Endpoint) -> io::Result<(Requests, Messages)> {
    Ok(over(endpoint::connect(endpoint.name()).await?))
}

/// Speak the protocol over an established stream, such as an in-memory pipe.
pub fn over<S>(stream: S) -> (Requests, Messages)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (reader, writer) = tokio::io::split(stream);
    (
        Requests {
            writer: Box::new(writer),
        },
        Messages {
            reader: Box::new(reader),
            length: [0; 4],
            body: None,
            filled: 0,
        },
    )
}

impl Requests {
    /// Send the handshake. The daemon answers with one encoded `Welcome`.
    ///
    /// # Errors
    /// Returns `InvalidData` above [`MAX_HELLO`] and any stream failure.
    pub async fn hello(&mut self, hello: &pb::Hello) -> io::Result<()> {
        frame::write(&mut self.writer, hello, MAX_HELLO).await
    }

    /// Send one request. Not cancel safe: drop the connection after a timeout.
    ///
    /// # Errors
    /// Returns `InvalidData` above [`MAX_REQUEST`] and any stream failure.
    pub async fn send(&mut self, request: &pb::Request) -> io::Result<()> {
        frame::write(&mut self.writer, request, MAX_REQUEST).await
    }

    /// As [`Self::hello`] or [`Self::send`], for a message that a client
    /// encoded. Fields that this build does not know reach the daemon.
    ///
    /// # Errors
    /// Returns `InvalidData` above [`MAX_REQUEST`] and any stream failure.
    pub async fn send_encoded(&mut self, message: &[u8]) -> io::Result<()> {
        frame::write_bytes(&mut self.writer, message, MAX_REQUEST).await
    }
}

impl Messages {
    /// The next encoded `Welcome` or `Message`, without its length prefix.
    /// `None` at a clean end of the stream, between two messages.
    ///
    /// Cancel safe. A dropped call keeps what it has read for the next one.
    ///
    /// # Errors
    /// Returns `InvalidData` above [`MAX_MESSAGE`] and `UnexpectedEof` inside
    /// a message. Drop the connection after any error.
    pub async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let Some(body) = &mut self.body else {
                let n = self.reader.read(&mut self.length[self.filled..]).await?;
                if n == 0 {
                    return if self.filled == 0 {
                        Ok(None)
                    } else {
                        Err(io::ErrorKind::UnexpectedEof.into())
                    };
                }
                self.filled += n;
                if self.filled == self.length.len() {
                    let length = u32::from_le_bytes(self.length) as usize;
                    if length > MAX_MESSAGE {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    self.body = Some(vec![0; length]);
                    self.filled = 0;
                }
                continue;
            };
            if self.filled < body.len() {
                let n = self.reader.read(&mut body[self.filled..]).await?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.filled += n;
                continue;
            }
            self.filled = 0;
            return Ok(self.body.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test]
    async fn a_cancelled_read_keeps_its_partial_message() {
        let (near, mut far) = tokio::io::duplex(64);
        let (_requests, mut messages) = over(near);
        let pause = Duration::from_millis(20);

        // Two bytes of the length, then the rest and half of the body.
        far.write_all(&[3, 0]).await.unwrap();
        assert!(tokio::time::timeout(pause, messages.next()).await.is_err());
        far.write_all(&[0, 0, b'a']).await.unwrap();
        assert!(tokio::time::timeout(pause, messages.next()).await.is_err());
        far.write_all(b"bc\0\0\0\0").await.unwrap();
        assert_eq!(messages.next().await.unwrap().unwrap(), b"abc");
        assert_eq!(messages.next().await.unwrap().unwrap(), b"");

        // A clean end between messages, and a break inside one.
        far.write_all(&[1, 0, 0]).await.unwrap();
        drop(far);
        let error = messages.next().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let (near, far) = tokio::io::duplex(64);
        drop(far);
        assert!(over(near).1.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_oversized_message_is_refused_before_it_is_read() {
        let (near, mut far) = tokio::io::duplex(64);
        let (_requests, mut messages) = over(near);
        let length = (MAX_MESSAGE as u32 + 1).to_le_bytes();
        far.write_all(&length).await.unwrap();
        let error = messages.next().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
