//! Mounts the shared chart workspace on the page's canvas.
use super::{Live, Replay};
use rxui::{
    IntoElement, View, ViewContext,
    web::{WebApp, WebCanvas},
};
use std::{cell::Cell, rc::Rc};
use verlet_ui::{style::themes, tasks::Panel, viewer::Viewer};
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

/// The task timeline as the root of its own canvas.
struct Board(Panel);

impl View for Board {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        self.0.view(&*cx, |board| Some(&mut board.0))
    }
}

#[wasm_bindgen]
pub struct Timeline {
    app: WebApp<Board>,
}

/// Mount the task timeline on the canvas with the ID `tasks`.
#[wasm_bindgen]
pub async fn mount_tasks() -> Result<Timeline, String> {
    let app = WebCanvas::new("tasks")
        .font(FONT)
        .theme(themes().dark)
        .mount(|cx| cx.new(|_| Board(Panel::default())))
        .await
        .map_err(|e| e.to_string())?;
    Ok(Timeline { app })
}

#[wasm_bindgen]
impl Timeline {
    /// Show the task trace of a recording with the playhead at a recorder
    /// time. Pan, zoom and the selection on the canvas stay.
    pub fn draw(&self, replay: &Replay, us: f64) -> Result<(), String> {
        let Some(lanes) = replay.lanes().cloned() else {
            return self.update(Panel::clear);
        };
        let at = replay.task_time(us.max(0.).round() as u64);
        self.update(move |panel| {
            if !panel
                .lanes()
                .is_some_and(|open| std::sync::Arc::ptr_eq(open, &lanes))
            {
                panel.open(lanes);
            }
            panel.seek(at);
        })
    }

    fn update(&self, change: impl FnOnce(&mut Panel)) -> Result<(), String> {
        self.app
            .update(|cx| self.app.root().update(cx, |board, _| change(&mut board.0)))
            .map_err(|e| e.to_string())
    }
}
