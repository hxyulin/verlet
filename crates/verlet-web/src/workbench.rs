//! The desktop's workbench for a page, with the page's file access.
use crate::FONT;
use verlet_desktop::web::{self, Host};
use wasm_bindgen::prelude::*;

/// A workbench on the page's canvas. It stays until the page goes away.
#[wasm_bindgen]
pub struct Workbench(web::Workbench);

/// Mount the workbench on the canvas with this ID. `host` opens and saves
/// files. Fails without WebGPU.
#[wasm_bindgen]
pub async fn workbench(canvas: String, host: Host) -> Result<Workbench, String> {
    rxui::web::log_panics();
    web::mount(&canvas, vec![FONT.to_vec()], host)
        .await
        .map(Workbench)
}

#[wasm_bindgen]
impl Workbench {
    /// Watch the session of the gateway that `host.connect` reaches.
    pub async fn watch(&self) -> Result<(), String> {
        self.0.watch().await
    }

    /// Show what an earlier view of this editor window left running.
    pub fn resume(&self) -> Result<(), String> {
        self.0.resume()
    }

    /// Follow the colors of the editor around the page.
    #[wasm_bindgen(js_name = setDark)]
    pub fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.0.set_dark(dark)
    }

    /// Open a recording, a workspace or a firmware image.
    pub async fn open(&self, path: String, bytes: Vec<u8>) -> Result<(), String> {
        self.0.open(path, bytes).await
    }
}
