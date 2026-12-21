use super::*;
use rxui::{Context, FileDialog, Task};

#[derive(Default)]
pub struct Manager {
    pub open: bool,
    pub loaded: Option<Loaded>,
    pub suggested: Option<PathBuf>,
    pub preview: Option<Box<Preview>>,
    pub rebind: Option<usize>,
    pub query: String,
    pub message: Option<String>,
    pub saving: Option<Task>,
    dialog: Option<rxui::DialogTask>,
    pub demo: Option<verlet_core::SessionId>,
    pub disconnect: Option<verlet_core::SessionId>,
}

impl Desk {
    pub fn back_to_sources(&mut self) {
        self.dashboard.preview = None;
        self.dashboard.rebind = None;
        if let Some(sid) = self.dashboard.demo.take() {
            let _ = self.runtime.detach(sid);
        }
    }

    pub fn rebind_workspace(&mut self) {
        let Some(active) = self.board() else { return };
        let Some(mut loaded) = active.charts().document.loaded.clone() else {
            return;
        };
        let snapshot = active.snapshot(&loaded.path);
        self.dashboard.open = true;
        match snapshot {
            Ok(snapshot) => {
                loaded.file = snapshot.file;
                self.dashboard.loaded = Some(loaded);
                self.preview_active();
            }
            Err(e) => self.dashboard.message = Some(e),
        }
    }

    pub fn close_dashboard(&mut self) {
        self.back_to_sources();
        self.dashboard.open = false;
        self.dashboard.dialog = None;
        self.dashboard.loaded = None;
        self.dashboard.suggested = None;
        self.dashboard.message = None;
        self.dashboard.disconnect = None;
    }

    pub fn preview_source(&mut self, result: Result<Destination, String>) {
        let Some(loaded) = self.dashboard.loaded.clone() else {
            return;
        };
        match result.and_then(|target| Preview::new(loaded, target)) {
            Ok(preview) => {
                self.dashboard.message = None;
                self.dashboard.preview = Some(Box::new(preview));
            }
            Err(e) => self.dashboard.message = Some(e),
        }
    }

    pub fn preview_active(&mut self) {
        let Some(board) = self.board() else { return };
        let dest = match board {
            Active::Live(w) => Workspace::empty(w.session.clone()).map(|mut other| {
                other.board = w.board.clone();
                Destination::Live(other)
            }),
            Active::Replay(p) => p.another_view().map(Destination::Replay),
        };
        self.preview_source(dest);
    }

    pub fn apply_workspace(&mut self) {
        let Some(mut preview) = self.dashboard.preview.take() else {
            return;
        };
        if let Err(e) = preview.restore(&self.pump, MAX_ROWS.saturating_sub(self.count())) {
            self.dashboard.message = Some(e);
            self.dashboard.preview = Some(preview);
            return;
        }
        match preview.target {
            Destination::Live(w) => {
                self.current = self.tabs.len();
                self.tabs.push(Tab::from_workspace(w));
                self.media.selected = None;
            }
            Destination::Replay(p) => {
                self.media.selected = Some(self.media.files.len());
                self.media.files.push(p);
            }
        }
        self.dashboard.demo = None;
        self.close_dashboard();
        self.error = None;
    }

    pub fn choose_dashboard(&mut self, recording: bool, cx: &mut Context<'_, Self>) {
        let token = self.board().map(|a| a.charts().document.token.clone());
        let dialog = if recording {
            FileDialog::new()
                .title("Locate recording")
                .filter("MCAP", ["mcap"])
        } else {
            FileDialog::new()
                .title("Open workspace")
                .filter("Verlet workspace", ["toml"])
        };
        match cx.pick_file(dialog, move |app, result, cx| match result {
            Ok(Some(path))
                if same_tab(
                    token.as_ref(),
                    app.board().map(|a| &a.charts().document.token),
                ) =>
            {
                app.load_dashboard(path, recording, cx)
            }
            Err(e) => app.dashboard.message = Some(e.to_string()),
            _ => {}
        }) {
            Ok(t) => self.dashboard.dialog = Some(t),
            Err(e) => self.dashboard.message = Some(e.to_string()),
        }
    }

    pub fn load_dashboard(&mut self, path: PathBuf, recording: bool, cx: &mut Context<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        self.dashboard.open = true;
        self.dashboard.message = None;
        let token = self.board().map(|a| a.charts().document.token.clone());
        enum Input {
            Workspace(Box<Loaded>, Option<PathBuf>),
            Recording(Box<Playback>),
        }
        self.opening = Some(cx.spawn_blocking(
            move || {
                if recording {
                    Playback::open(&path).map(Box::new).map(Input::Recording)
                } else {
                    Loaded::open(path).map(|l| {
                        let suggested = l.suggested_recording();
                        Input::Workspace(Box::new(l), suggested)
                    })
                }
            },
            move |app, outcome, _| {
                app.opening = None;
                let active = app.board().map(|a| &a.charts().document.token);
                if !app.dashboard.open || !same_tab(token.as_ref(), active) {
                    return;
                }
                match outcome.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(Input::Recording(p)) => app.preview_source(Ok(Destination::Replay(*p))),
                    Ok(Input::Workspace(loaded, suggested)) => {
                        app.dashboard.suggested = suggested;
                        app.dashboard.loaded = Some(*loaded);
                        app.dashboard.preview = None;
                    }
                    Err(e) => app.dashboard.message = Some(e),
                }
            },
        ));
    }

    pub fn save_dashboard_as(&mut self, cx: &mut Context<'_, Self>) {
        let Some(active) = self.board() else { return };
        let token = active.charts().document.token.clone();
        let dialog = FileDialog::new()
            .title("Save workspace as")
            .filter("Verlet workspace", ["toml"])
            .file_name("dashboard.verlet.toml");
        match cx.save_file(dialog, move |app, result, cx| match result {
            Ok(Some(mut path)) => {
                if !app
                    .board()
                    .is_some_and(|a| Arc::ptr_eq(&token, &a.charts().document.token))
                {
                    return;
                }
                if path.extension().is_none() {
                    path.set_extension("verlet.toml");
                }
                app.save_dashboard(path, cx);
            }
            Err(e) => app.dashboard.message = Some(e.to_string()),
            _ => {}
        }) {
            Ok(t) => self.dashboard.dialog = Some(t),
            Err(e) => self.dashboard.message = Some(e.to_string()),
        }
    }

    pub fn save_dashboard(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.dashboard.saving.is_some() {
            return;
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            self.dashboard.message = Some("Use a .toml file name".into());
            return;
        }
        let Some(active) = self.board() else { return };
        let doc = &active.charts().document;
        let token = doc.token.clone();
        let previous = doc.loaded.clone();
        let snapshot = match active.snapshot(&path) {
            Ok(s) => s,
            Err(e) => {
                self.dashboard.message = Some(e);
                return;
            }
        };
        self.dashboard.message = None;
        self.dashboard.saving = Some(cx.spawn_blocking(
            move || snapshot.save(path, previous),
            move |app, outcome, _| {
                app.dashboard.saving = None;
                let Some(doc) = app.document_mut().filter(|d| Arc::ptr_eq(&token, &d.token)) else {
                    return;
                };
                match outcome.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok((snapshot, loaded)) => {
                        doc.names = snapshot.names;
                        doc.panels = snapshot.panels;
                        doc.loaded = Some(loaded);
                        app.dashboard.message = Some("Workspace saved".into());
                    }
                    Err(e) => app.dashboard.message = Some(e),
                }
            },
        ));
    }
}

fn same_tab(a: Option<&Arc<()>>, b: Option<&Arc<()>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}
