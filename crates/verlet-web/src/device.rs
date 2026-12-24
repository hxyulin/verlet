//! The session service in a worker, over a serial port of this browser.
use js_sys::{Array, Error, Uint8Array};
use std::{future::Future, io};
use tokio::sync::mpsc;
use verlet_core::link::{Pipe, serial::PortInfo};
use verlet_device::Platform;
use wasm_bindgen::prelude::*;
use web_time::{Duration, Instant};

#[wasm_bindgen]
extern "C" {
    /// What the worker does for one connection.
    pub type DeviceHost;

    /// The names of the ports that the user has allowed.
    #[wasm_bindgen(method, catch)]
    async fn ports(this: &DeviceHost) -> Result<JsValue, JsValue>;

    /// Open a port by its name. Resolves to a [`Line`].
    #[wasm_bindgen(method, catch)]
    async fn open(this: &DeviceHost, path: &str, baud: u32) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method)]
    fn send(this: &DeviceHost, message: Uint8Array);

    #[wasm_bindgen(method)]
    fn save(this: &DeviceHost, path: &str, file: Uint8Array);

    /// 16 random bytes.
    #[wasm_bindgen(method)]
    fn random(this: &DeviceHost) -> Uint8Array;

    type Line;

    /// The next bytes, or null after this many milliseconds.
    #[wasm_bindgen(method, catch)]
    async fn read(this: &Line, ms: f64) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, catch)]
    async fn write(this: &Line, bytes: Uint8Array) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method)]
    fn close(this: &Line);
}

fn failed(error: JsValue) -> io::Error {
    let text = error.dyn_ref::<Error>().map(|e| String::from(e.message()));
    io::Error::other(text.unwrap_or_else(|| "The browser gave no reason".into()))
}

struct SerialLine {
    line: Line,
    opened: Instant,
    /// Received bytes from `start` on have not been read.
    chunk: Vec<u8>,
    start: usize,
}

impl Drop for SerialLine {
    fn drop(&mut self) {
        self.line.close();
    }
}

impl Pipe for SerialLine {
    async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let written = self.line.write(Uint8Array::from(bytes)).await;
        written.map(drop).map_err(failed)
    }

    async fn read(&mut self, buffer: &mut [u8], wait: Duration) -> io::Result<usize> {
        if self.start == self.chunk.len() {
            let ms = wait.as_secs_f64() * 1000.;
            let bytes = self.line.read(ms).await.map_err(failed)?;
            let Some(bytes) = bytes.dyn_ref::<Uint8Array>() else {
                return Ok(0);
            };
            (self.chunk, self.start) = (bytes.to_vec(), 0);
        }
        let left = &self.chunk[self.start..];
        let count = left.len().min(buffer.len());
        buffer[..count].copy_from_slice(&left[..count]);
        self.start += count;
        Ok(count)
    }

    fn elapsed(&self) -> Duration {
        self.opened.elapsed()
    }
}

struct Browser(DeviceHost);

impl Platform for Browser {
    type Pipe = SerialLine;

    async fn ports(&self) -> Vec<PortInfo> {
        let names = self.0.ports().await.unwrap_or_default();
        let names = names.dyn_into::<Array>().unwrap_or_default();
        let names = names.iter().filter_map(|name| name.as_string());
        names
            .map(|path| PortInfo {
                path,
                product: None,
                serial_number: None,
            })
            .collect()
    }

    fn open(&self, path: &str, baud: u32) -> impl Future<Output = io::Result<SerialLine>> {
        async move {
            let line = self.0.open(path, baud).await.map_err(failed)?;
            Ok(SerialLine {
                line: line.unchecked_into(),
                opened: Instant::now(),
                chunk: Vec::new(),
                start: 0,
            })
        }
    }

    fn send(&self, message: Vec<u8>) {
        self.0.send(Uint8Array::from(message.as_slice()));
    }

    fn save(&self, path: &str, file: Vec<u8>) {
        self.0.save(path, Uint8Array::from(file.as_slice()));
    }

    fn random(&self) -> [u8; 16] {
        let mut bytes = [0; 16];
        self.0.random().copy_to(&mut bytes);
        bytes
    }
}

/// One connection of a page to the service in this worker. Freeing it closes
/// the connection, which releases the board and saves its recording.
#[wasm_bindgen]
pub struct Device(mpsc::UnboundedSender<Vec<u8>>);

#[wasm_bindgen]
impl Device {
    #[wasm_bindgen(constructor)]
    pub fn new(host: DeviceHost) -> Self {
        let (sender, messages) = mpsc::unbounded_channel();
        let build = concat!("verlet-web ", env!("CARGO_PKG_VERSION"));
        wasm_bindgen_futures::spawn_local(verlet_device::serve(Browser(host), build, messages));
        Self(sender)
    }

    /// Take one message of the page.
    pub fn receive(&self, message: Vec<u8>) {
        // A service that refused the handshake has ended.
        let _ = self.0.send(message);
    }
}
