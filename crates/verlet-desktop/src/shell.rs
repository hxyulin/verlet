//! What only the host of the workbench can do: ask for files, open links and
//! quit. The desktop asks the operating system, a browser build its page.
//!
//! [`disk`](crate::disk) reads and writes the paths that these dialogs return.

#[cfg(target_family = "wasm")]
mod page;
#[cfg(target_family = "wasm")]
pub use page::*;

#[cfg(not(target_family = "wasm"))]
pub use native::*;

#[cfg(not(target_family = "wasm"))]
mod native {
    use rxui::{Cx, Task};
    use std::{cell::Cell, rc::Rc};
    pub type DialogError = String;
    type ApplicationError = String;
    type DialogResult<T> = Result<T, DialogError>;
    type DesktopResult = DialogResult<()>;
    // Dropping an in-flight request invalidates its eventual OS reply.
    pub struct DialogTask(Option<Rc<Cell<bool>>>);
    impl DialogTask {
        pub fn detach(mut self) {
            self.0.take();
        }
    }
    impl Drop for DialogTask {
        fn drop(&mut self) {
            if let Some(flag) = &self.0 {
                flag.set(true);
            }
        }
    }
    pub enum CloseResponse {
        Close,
        KeepOpen,
    }

    pub enum FileDropEvent {
        Hovered(PathBuf),
        Cancelled,
        Dropped(PathBuf),
    }

    pub use rxui::FileDialog;
    use std::{
        path::PathBuf,
        sync::{Arc, atomic::AtomicBool},
    };
    use verlet_core::build::{Done, Job, Recipe};
    use verlet_inspect::Server;

    pub fn system_theme() -> rxui::ThemeMode {
        rxui::ThemeMode::System
    }

    pub fn opens_ports() -> bool {
        false
    }

    pub fn builds() -> bool {
        true
    }

    /// Only an editor around the workbench shows source.
    pub fn shows_source() -> bool {
        false
    }

    pub fn show_source(_path: &str, _line: u32) {}

    pub fn shares() -> bool {
        cfg!(feature = "native")
    }

    /// Let the programs of this user ask for the open views.
    #[cfg(feature = "native")]
    pub fn share(wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Server> {
        Server::start(wake)
    }

    #[cfg(not(feature = "native"))]
    pub fn share(_wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Server> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    /// Where builds are remembered. Tests must not touch the user's.
    fn builds_file() -> Option<PathBuf> {
        Recipe::history_file().filter(|_| !cfg!(test))
    }

    pub fn last_project() -> Option<PathBuf> {
        Recipe::last_folder(&builds_file()?)
    }

    /// Run the tools of a project. `finish` works on the result off the UI
    /// thread.
    pub fn run_build<T: 'static, R: Send + 'static>(
        cx: &mut Cx<'_, T>,
        job: Job,
        cancel: Arc<AtomicBool>,
        finish: impl FnOnce(Done) -> R + Send + 'static,
        done: impl FnOnce(&mut T, Result<R, String>, &mut Cx<'_, T>) + 'static,
    ) -> Task {
        cx.spawn_blocking(
            move || finish(job.run(builds_file().as_deref(), &cancel)),
            |app, result, cx| {
                cx.notify();
                done(app, result.map_err(|e| e.to_string()), cx)
            },
        )
    }

    /// A build here watches its own flag.
    pub fn stop_build() {}

    pub fn pick_file<T: 'static>(
        cx: &mut Cx<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Cx<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        let cancelled = Rc::new(Cell::new(false));
        let task = DialogTask(Some(cancelled.clone()));
        cx.pick_file(dialog, move |app, path, cx| {
            if !cancelled.get() {
                done(app, Ok(path), cx);
                cx.notify();
            }
        });
        Ok(task)
    }

    pub fn pick_folder<T: 'static>(
        cx: &mut Cx<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Cx<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        let cancelled = Rc::new(Cell::new(false));
        let task = DialogTask(Some(cancelled.clone()));
        cx.pick_folder(dialog, move |app, path, cx| {
            if !cancelled.get() {
                done(app, Ok(path), cx);
                cx.notify();
            }
        });
        Ok(task)
    }

    pub fn save_file<T: 'static>(
        cx: &mut Cx<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Cx<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        let cancelled = Rc::new(Cell::new(false));
        let task = DialogTask(Some(cancelled.clone()));
        cx.save_file(dialog, move |app, path, cx| {
            if !cancelled.get() {
                done(app, Ok(path), cx);
                cx.notify();
            }
        });
        Ok(task)
    }

    pub fn open_url<T: 'static>(
        cx: &mut Cx<'_, T>,
        url: String,
        done: impl FnOnce(&mut T, DesktopResult, &mut Cx<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        cx.open_url(&url);
        // rc.1 reports dispatch only. No OS completion follows.
        Ok(cx.spawn_local(async {}, |app, _, cx| {
            done(app, Ok(()), cx);
            cx.notify();
        }))
    }

    pub fn reveal_file<T: 'static>(
        cx: &mut Cx<'_, T>,
        path: PathBuf,
        done: impl FnOnce(&mut T, DesktopResult, &mut Cx<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        cx.reveal_file(path);
        // rc.1 reports dispatch only. No OS completion follows.
        Ok(cx.spawn_local(async {}, |app, _, cx| {
            done(app, Ok(()), cx);
            cx.notify();
        }))
    }

    pub fn request_quit<T: 'static>(cx: &mut Cx<'_, T>) -> Result<(), ApplicationError> {
        cx.request_quit();
        Ok(())
    }
}
