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
    pub type DialogError = String;
    type ApplicationError = String;
    type DialogResult<T> = Result<T, DialogError>;
    type DesktopResult = DialogResult<()>;
    pub type DialogTask = Task;
    pub enum CloseResponse {
        Close,
        KeepOpen,
    }

    pub enum FileDropEvent {
        Hovered,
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
        Ok(cx.try_pick_file(dialog, move |app, result, cx| {
            done(app, result.map_err(|error| error.to_string()), cx);
            cx.notify();
        }))
    }

    pub fn pick_folder<T: 'static>(
        cx: &mut Cx<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Cx<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        Ok(cx.try_pick_folder(dialog, move |app, result, cx| {
            done(app, result.map_err(|error| error.to_string()), cx);
            cx.notify();
        }))
    }

    pub fn save_file<T: 'static>(
        cx: &mut Cx<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Cx<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        Ok(cx.try_save_file(dialog, move |app, result, cx| {
            done(app, result.map_err(|error| error.to_string()), cx);
            cx.notify();
        }))
    }

    pub fn open_url<T: 'static>(
        cx: &mut Cx<'_, T>,
        url: String,
        done: impl FnOnce(&mut T, DesktopResult, &mut Cx<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        Ok(cx.try_open_url(&url, move |app, result, cx| {
            done(app, result.map_err(|error| error.to_string()), cx);
            cx.notify();
        }))
    }

    pub fn reveal_file<T: 'static>(
        cx: &mut Cx<'_, T>,
        path: PathBuf,
        done: impl FnOnce(&mut T, DesktopResult, &mut Cx<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        Ok(cx.try_reveal_file(path, move |app, result, cx| {
            done(app, result.map_err(|error| error.to_string()), cx);
            cx.notify();
        }))
    }

    pub fn request_quit<T: 'static>(cx: &mut Cx<'_, T>) -> Result<(), ApplicationError> {
        cx.request_quit();
        Ok(())
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod migration {
    use super::*;
    use rxui::{TestUi, Ui, View};

    #[derive(Default)]
    struct Host(Vec<String>);
    impl View for Host {
        fn build(&self, _: &mut Ui<'_, Self>) {}
    }

    #[test]
    fn file_callbacks_separate_failure_cancel_and_dropped_reply() {
        let mut ui = TestUi::new(Host::default(), [300., 200.]);
        let request = |ui: &mut TestUi<Host>| {
            ui.update(|_, cx| {
                pick_file(cx, FileDialog::new(), |host, result, _| {
                    host.0.push(match result {
                        Ok(Some(path)) => path.display().to_string(),
                        Ok(None) => "cancel".into(),
                        Err(reason) => reason,
                    });
                })
                .unwrap()
            })
        };
        request(&mut ui).detach();
        ui.fail_file_dialog(std::io::Error::other("offline"));
        request(&mut ui).detach();
        ui.choose_files(Vec::<String>::new());
        drop(request(&mut ui));
        ui.choose_files(["stale.mcap"]);
        request(&mut ui).detach();
        ui.choose_files(["active.mcap"]);
        assert_eq!(
            ui.read(|h| h.0.clone()),
            ["offline", "cancel", "active.mcap"]
        );
    }

    #[test]
    fn invalid_url_never_reports_success() {
        let mut ui = TestUi::new(Host::default(), [300., 200.]);
        ui.update(|_, cx| {
            open_url(cx, "no scheme".into(), |host, result, _| {
                host.0.push(result.unwrap_err());
            })
            .unwrap()
            .detach();
        });
        ui.finish_tasks();
        assert!(ui.opened().is_empty());
        assert_eq!(ui.read(|h| h.0.len()), 1);
    }
}
