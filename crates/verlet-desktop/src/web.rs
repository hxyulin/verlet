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
pub struct Workbench(Rc<Mounted>);
struct Mounted {
    _app: WebApp,
    root: rxui::Entity<Desk>,
    wake: rxui::Sender<()>,
    _worker: rxui::Task,
    updating: std::cell::Cell<bool>,
}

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
    desk.inspect_wake = Some(desk.pump.worker_wake({
        let wake = Arc::clone(&wake);
        move || wake.notify_one()
    }));
    desk.prefs = Preferences::load();
    let appearance = desk.prefs.appearance.mode();
    let mut page = WebCanvas::new(canvas);
    for font in fonts {
        page = page.font(font);
    }
    let root = rxui::Entity::new(desk);
    let app = page
        .rendering(rxui::Rendering::Gpu)
        .themes(view::themes())
        .theme_mode(appearance.unwrap_or(ThemeMode::HighContrast))
        .mount({
            let root = root.clone();
            move || root
        })
        .await
        .map_err(|e| e.to_string())?;
    if !app.is_gpu() {
        return Err("WebGPU unavailable".into());
    }
    let (sender, worker) = root.update(|_, cx| {
        let sender = cx.sender(|_, (), _| {});
        let work = cx.sender(move |desk, (), cx| {
            desk.woken(cx);
            if let Some(error) = failures.borrow_mut().pop() {
                desk.error = Some(error);
                cx.notify();
            }
        });
        let worker = cx.spawn_local(
            async move {
                loop {
                    wake.notified().await;
                    if matches!(work.send(()), Err(rxui::SendError::Closed(()))) {
                        break;
                    }
                }
            },
            |_, _, _| {},
        );
        (sender, worker)
    });
    let bench = Workbench(Rc::new(Mounted {
        _app: app,
        root,
        wake: sender,
        _worker: worker,
        updating: Default::default(),
    }));
    bench.update(|desk, cx| {
        desk.schedule_layout_save(cx);
        desk.greet();
    })?;
    Ok(bench)
}

impl Workbench {
    fn update<R>(
        &self,
        change: impl FnOnce(&mut Desk, &mut rxui::Cx<'_, Desk>) -> R,
    ) -> Result<R, String> {
        if self.0.updating.replace(true) {
            return Err("Workbench is busy".into());
        }
        let result = self.0.root.update(|desk, cx| {
            let r = change(desk, cx);
            cx.notify();
            r
        });
        self.0.updating.set(false);
        match self.0.wake.send(()) {
            Ok(()) | Err(rxui::SendError::Full(())) => Ok(result),
            Err(rxui::SendError::Closed(())) => Err("Workbench closed".into()),
        }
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
