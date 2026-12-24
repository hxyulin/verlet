//! A `verlet.session.v1` service on one task, without threads or a runtime.
//!
//! A browser that opens a serial port has no daemon beside it. [`serve`]
//! answers one connection there, so the workbench uses the same client as
//! everywhere else. The [`Platform`] opens ports and keeps finished files.
//!
//! A connection attaches one board at a time through the firmware runtime. It
//! reads, watches, records and follows tasks. It refuses every other request
//! with `unsupported_request`.

mod recording;
mod serve;

use std::io;

use tokio::sync::mpsc;
use verlet_core::link::Pipe;
use verlet_core::link::serial::PortInfo;

/// What the host of the service provides.
#[allow(async_fn_in_trait)]
pub trait Platform {
    /// An open port. Dropping it closes the port.
    type Pipe: Pipe;

    /// The ports that [`Self::open`] can open.
    async fn ports(&self) -> Vec<PortInfo>;

    /// Opens a port with 8 data bits, no parity, one stop bit and no flow
    /// control. Waits for an earlier use of the port to close.
    ///
    /// # Errors
    /// Reports a port that is absent or in use.
    async fn open(&self, path: &str, baud: u32) -> io::Result<Self::Pipe>;

    /// Sends one message to the client.
    fn send(&self, message: Vec<u8>);

    /// Keeps a finished recording under the path that the client chose.
    fn save(&self, path: &str, file: Vec<u8>);

    /// Unpredictable bytes for IDs.
    fn random(&self) -> [u8; 16];
}

/// Serves one connection until `messages` closes. Each item is one whole
/// message of the client. The board is then released, and a recording that
/// still runs is saved.
pub async fn serve(
    platform: impl Platform,
    build: &str,
    messages: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    serve::Service::run(platform, build, messages).await;
}
