//! Mounts the shared chart workspace on the page's canvas.
use super::{Live, Replay};
use rxui::web::{WebApp, WebCanvas};
use std::{cell::Cell, rc::Rc};
use verlet_ui::{style::themes, viewer::Viewer};
use wasm_bindgen::prelude::*;

// A browser exposes no system fonts to WebAssembly.
const FONT: &[u8] = include_bytes!("../fonts/SourceSans3-Regular.otf");

#[wasm_bindgen]
pub struct Chart {
    app: WebApp<Viewer>,
    // The page's signal menu, as last mirrored into the workspace.
    selected: Cell<Option<usize>>,
}

#[wasm_bindgen]
pub async fn mount() -> Result<Chart, String> {
    let app = WebCanvas::new("chart")
        .font(FONT)
        .theme(themes().dark)
        .mount(|cx| cx.new(|_| Viewer::default()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Chart {
        app,
        selected: Cell::new(None),
    })
}

#[wasm_bindgen]
impl Chart {
    /// Show a recording at a recorder time. A signal newly chosen in the
    /// page's menu joins the workspace. Signals toggled on the canvas stay.
    pub fn draw(&self, replay: &Replay, us: f64) -> Result<(), String> {
        let tracks = replay.tracks.clone();
        let chosen = replay.selected;
        let changed = self.selected.replace(Some(chosen)) != Some(chosen);
        self.update(move |viewer| {
            if !viewer
                .source()
                .is_some_and(|open| Rc::ptr_eq(open, &tracks))
            {
                viewer.open(tracks);
                viewer.show(chosen);
            } else if changed {
                viewer.show(chosen);
            }
            viewer.seek(us.max(0.).round() as u64);
        })
    }

    /// Draw the live window. Call [`Live::refresh`] first.
    pub fn draw_live(&self, live: &Live) -> Result<(), String> {
        let feed = live.feed();
        self.selected.set(None);
        self.update(|viewer| viewer.follow(feed))
    }

    fn update(&self, change: impl FnOnce(&mut Viewer)) -> Result<(), String> {
        self.app
            .update(|cx| self.app.root().update(cx, |viewer, _| change(viewer)))
            .map_err(|e| e.to_string())
    }
}
