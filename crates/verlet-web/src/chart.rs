//! Mounts the shared chart workspace on the live page's canvas.
use super::{Live, Mounted};
use verlet_ui::viewer::Viewer;
use wasm_bindgen::prelude::*;
#[wasm_bindgen]
pub struct Chart {
    app: Mounted<Viewer>,
}

/// Mount the chart workspace on the canvas with the ID `chart`.
#[wasm_bindgen]
pub async fn mount() -> Result<Chart, String> {
    let app = Mounted::mount("chart", Viewer::default(), rxui::ThemeMode::Dark).await?;
    Ok(Chart { app })
}

#[wasm_bindgen]
impl Chart {
    /// Draw the live window. Call [`Live::refresh`] first.
    pub fn draw_live(&self, live: &Live) -> Result<(), String> {
        let feed = live.feed();
        self.app.update(|viewer, _| viewer.follow(feed))
    }
}
