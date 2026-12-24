//! The workbench on a canvas of a page.
pub use crate::shell::Host;
use crate::{Desk, Session, preferences::Preferences, reader::Pump, shell, view};
use rxui::{
    ThemeMode,
    web::{WebApp, WebCanvas},
};
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc};
use tokio::sync::Notify;
use verlet_core::Runtime;

/// A mounted workbench. It stays until the page goes away.
#[derive(Clone)]
pub struct Workbench(Rc<WebApp<Desk>>);

/// Mount the workbench on a canvas. The first font is the default face.
///
/// # Errors
/// Reports a missing canvas and a browser without WebGPU.
pub async fn mount(canvas: &str, fonts: Vec<Vec<u8>>, host: Host) -> Result<Workbench, String> {
    let wake = Arc::new(Notify::new());
    let failures = Rc::new(RefCell::new(Vec::new()));
    shell::install(host, {
        let (failures, wake) = (Rc::clone(&failures), Arc::clone(&wake));
        move |error| {
            failures.borrow_mut().push(error);
            wake.notify_one();
        }
    });
    let settings = crate::preferences::config_path().ok_or("no settings path")?;
    shell::load(&settings).await;

    let pump = Pump::new({
        let wake = Arc::clone(&wake);
        move || {
            wake.notify_one();
            true
        }
    })
    .map_err(|e| e.to_string())?;
    let mut desk = Desk::new(Arc::new(Runtime::new()), pump, None)?;
    desk.inspect_wake = Some(Arc::new({
        let wake = Arc::clone(&wake);
        move || wake.notify_one()
    }));
    desk.prefs = Preferences::load();
    let appearance = desk.prefs.appearance.mode();
    let mut page = WebCanvas::new(canvas);
    for font in fonts {
        page = page.font(font);
    }
    let app = page
        .mount(move |cx| {
            // A page always has these services.
            let _ = cx.set_theme_set(view::themes());
            if let Some(mode) = appearance {
                let _ = cx.set_theme_mode(mode);
            }
            cx.set_keymap(view::keymap());
            cx.new(|_| desk)
        })
        .await
        .map_err(|e| e.to_string())?;
    let bench = Workbench(Rc::new(app));
    bench.update(|desk, cx| {
        desk.schedule_layout_save(cx);
        desk.greet();
    })?;
    let woken = bench.clone();
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            wake.notified().await;
            let failed = failures.borrow_mut().pop();
            let _ = woken.update(|desk, cx| {
                desk.woken(cx);
                desk.error = failed.or(desk.error.take());
            });
        }
    });
    Ok(bench)
}

impl Workbench {
    fn update<R>(
        &self,
        change: impl FnOnce(&mut Desk, &mut rxui::Context<'_, Desk>) -> R,
    ) -> Result<R, String> {
        let app = &self.0;
        app.update(|cx| app.root().update(cx, change))
            .map_err(|e| e.to_string())
    }

    /// Watch the session of the gateway that the page connects to. The gateway
    /// refuses changes, so their controls are off.
    ///
    /// # Errors
    /// Reports a page without a gateway, a refused session and a busy view.
    pub async fn watch(&self) -> Result<(), String> {
        let session = Session::join_served().await?;
        self.update(|desk, _| desk.resume_viewer(session))?
    }

    /// Show the session and layout that an earlier view of this editor window
    /// left, if the session still runs.
    ///
    /// # Errors
    /// Reports a busy view.
    pub fn resume(&self) -> Result<(), String> {
        self.update(|desk, cx| desk.resume_last(cx))
    }

    /// Follow the colors of the editor. Light or Dark in Settings wins.
    ///
    /// # Errors
    /// Reports a busy view.
    pub fn set_dark(&self, dark: bool) -> Result<(), String> {
        shell::set_system_theme(if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        });
        self.update(|desk, cx| {
            if let Some(mode) = desk.prefs.appearance.mode() {
                // A page always has this service.
                let _ = cx.set_theme_mode(mode);
            }
        })
    }

    /// Open a file as the Open command does, whatever its kind.
    ///
    /// # Errors
    /// Reports a view that is busy. The workbench shows a file that it cannot
    /// read.
    pub async fn open(&self, path: String, bytes: Vec<u8>) -> Result<(), String> {
        let path = shell::adopt(PathBuf::from(path), bytes)
            .await
            .map_err(|e| e.to_string())?;
        self.update(|desk, cx| desk.open_path(path, cx))
    }
}
