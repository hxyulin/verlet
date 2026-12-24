//! Mounts the replay [`Workspace`] on the page's one canvas and carries
//! what only the page can do: the file chooser, the fetch and navigation.
use crate::{FONT, Request, Workspace};
use rxui::web::{WebApp, WebCanvas};
use std::rc::Rc;
use verlet_ui::style::themes;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// The page's side of the viewer.
    pub type Page;
    /// Show the file chooser, then call [`App::open`].
    #[wasm_bindgen(method)]
    fn pick(this: &Page);
    /// Fetch the PI demo, then call [`App::open_example`].
    #[wasm_bindgen(method)]
    fn example(this: &Page);
    /// Leave for the homepage.
    #[wasm_bindgen(method)]
    fn home(this: &Page);
    #[wasm_bindgen(js_namespace = performance)]
    fn now() -> f64;
}

fn theme(dark: bool) -> rxui::Theme {
    let themes = themes();
    if dark { themes.dark } else { themes.light }
}

#[wasm_bindgen]
pub struct App {
    app: WebApp<Workspace>,
}

/// Recordings for the plain viewer when the browser cannot start WebGPU.
#[wasm_bindgen]
pub fn example_bytes(name: &str) -> Option<Vec<u8>> {
    crate::workspace::bundled(name).map(|(_, _, bytes)| bytes.to_vec())
}

/// Mount the viewer on the canvas with the ID `app`. An `embedded` viewer
/// shows the one recording of an editor tab. Fails without WebGPU.
#[wasm_bindgen]
pub async fn start(page: Page, dark: bool, embedded: bool) -> Result<App, String> {
    rxui::web::log_panics();
    let page = Rc::new(page);
    let app = WebCanvas::new("app")
        .font(FONT)
        .theme(theme(dark))
        .mount(move |cx| {
            cx.new(|_| {
                let view = Workspace::new(now, move |request| match request {
                    Request::Pick => page.pick(),
                    Request::Example => page.example(),
                    Request::Home => page.home(),
                });
                if embedded { view.embedded() } else { view }
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(App { app })
}

#[wasm_bindgen]
impl App {
    /// The canvas size in CSS pixels.
    pub fn resize(&self, width: f32, height: f32) -> Result<(), String> {
        self.update(|view| view.resize([width, height]))
    }

    /// Follow the system color scheme.
    pub fn set_dark(&self, dark: bool) -> Result<(), String> {
        self.app.set_theme(theme(dark)).map_err(|e| e.to_string())
    }

    /// The page started to read a file.
    pub fn opening(&self, name: String) -> Result<(), String> {
        self.update(|view| view.opening(name))
    }

    /// The page could not read a file.
    pub fn fail(&self, message: String) -> Result<(), String> {
        self.update(|view| view.fail(message))
    }

    /// Open a file that the user chose in a new tab. The view reports a
    /// file that does not decode, and this returns its message.
    pub fn open(&self, name: String, bytes: &[u8]) -> Result<Option<String>, String> {
        self.update(|view| view.open(name, bytes, 0).err())
    }

    /// Show the fetched PI demo at the peak that the homepage marks.
    pub fn open_example(&self, bytes: &[u8]) -> Result<(), String> {
        self.update(|view| drop(view.open_demo(bytes)))
    }

    /// Open a recording that ships inside the viewer: `tasks` or `mixed`.
    /// False for any other name.
    pub fn example(&self, name: &str) -> Result<bool, String> {
        self.update(|view| view.example(name))
    }

    fn update<R>(&self, change: impl FnOnce(&mut Workspace) -> R) -> Result<R, String> {
        self.app
            .update(|cx| self.app.root().update(cx, |view, _| change(view)))
            .map_err(|e| e.to_string())
    }
}
