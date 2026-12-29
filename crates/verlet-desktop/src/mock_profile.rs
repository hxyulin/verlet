//! Opens a mock described by a TOML profile in a new tab.

use crate::shell::{self, FileDialog};
use std::path::{Path, PathBuf};

use rxui::Cx;
use verlet_core::{Runtime, Session, mock_profile};

use crate::{Desk, Tab, model::Workspace};

impl Desk {
    pub(crate) fn pick_profile(&mut self, cx: &mut Cx<'_, Self>) {
        self.error = None;
        let dialog = FileDialog::new()
            .title("Open a mock profile")
            .filter("Mock profile", ["toml"]);
        match shell::pick_file(cx, dialog, |app, result, cx| match result {
            Ok(Some(path)) => app.open_profile(path, cx),
            Err(e) => app.error = Some(e.to_string()),
            Ok(None) => {}
        }) {
            Ok(t) => t.detach(),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub(crate) fn open_profile(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        let runtime = self.runtime.clone();
        self.error = None;
        self.opening = Some(cx.spawn_blocking(
            move || open(&runtime, &path),
            |app, outcome, cx| {
                cx.notify();
                app.opening = None;
                let work = outcome
                    .map_err(|e| e.to_string())
                    .and_then(|session| session)
                    .and_then(Workspace::empty);
                match work {
                    // The catalog is the author's, so no watch starts by itself.
                    Ok(work) => app.add_tab(Tab::from_workspace(work)),
                    Err(e) => app.error = Some(e),
                }
            },
        ));
    }
}

fn open(runtime: &Runtime, path: &Path) -> Result<Session, String> {
    let refuse = |e: String| format!("{}: {e}", path.display());
    let text = mock_profile::read(path).map_err(|e| refuse(e.to_string()))?;
    let target = mock_profile::target(&text).map_err(|e| refuse(e.to_string()))?;
    let id = runtime.attach_mock(target).map_err(|e| e.to_string())?;
    runtime.client().open(id).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) fn attach(runtime: &Runtime, path: &Path) -> Result<Workspace, String> {
    open(runtime, path).and_then(Workspace::empty)
}
