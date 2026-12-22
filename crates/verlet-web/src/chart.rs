//! Mounts the shared chart workspace on the live page's canvas.
use super::{FONT, Live};
use rxui::web::{WebApp, WebCanvas};
use verlet_ui::{style::themes, viewer::Viewer};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Chart {
    app: WebApp<Viewer>,
}

/// Mount the chart workspace on the canvas with the ID `chart`.
#[wasm_bindgen]
pub async fn mount() -> Result<Chart, String> {
    let app = WebCanvas::new("chart")
        .font(FONT)
        .theme(themes().dark)
        .mount(|cx| cx.new(|_| Viewer::default()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Chart { app })
}

#[wasm_bindgen]
impl Chart {
    /// Draw the live window. Call [`Live::refresh`] first.
    pub fn draw_live(&self, live: &Live) -> Result<(), String> {
        let feed = live.feed();
        self.app
            .update(|cx| self.app.root().update(cx, |viewer, _| viewer.follow(feed)))
            .map_err(|e| e.to_string())
    }
}
