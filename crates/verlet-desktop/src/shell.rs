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
    use rxui::{ApplicationError, Context, DesktopResult, DialogResult, Task};
    pub use rxui::{CloseResponse, DialogError, DialogTask, FileDialog, FileDropEvent};
    use std::path::PathBuf;

    pub fn system_theme() -> rxui::ThemeMode {
        rxui::ThemeMode::System
    }

    pub fn opens_ports() -> bool {
        false
    }

    pub fn pick_file<T: 'static>(
        cx: &mut Context<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Context<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        cx.pick_file(dialog, done)
    }

    pub fn pick_folder<T: 'static>(
        cx: &mut Context<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Context<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        cx.pick_folder(dialog, done)
    }

    pub fn save_file<T: 'static>(
        cx: &mut Context<'_, T>,
        dialog: FileDialog,
        done: impl FnOnce(&mut T, DialogResult<Option<PathBuf>>, &mut Context<'_, T>) + 'static,
    ) -> Result<DialogTask, ApplicationError> {
        cx.save_file(dialog, done)
    }

    pub fn open_url<T: 'static>(
        cx: &mut Context<'_, T>,
        url: String,
        done: impl FnOnce(&mut T, DesktopResult, &mut Context<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        cx.open_url(url, done)
    }

    pub fn reveal_file<T: 'static>(
        cx: &mut Context<'_, T>,
        path: PathBuf,
        done: impl FnOnce(&mut T, DesktopResult, &mut Context<'_, T>) + 'static,
    ) -> Result<Task, ApplicationError> {
        cx.reveal_file(path, done)
    }

    pub fn request_quit<T: 'static>(cx: &mut Context<'_, T>) -> Result<(), ApplicationError> {
        cx.request_quit()
    }
}
