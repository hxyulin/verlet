use super::*;
use crate::shell::{self, FileDialog};
use rxui::{Cx, Task};

/// What the workspace window shows. Files, the app and sharing stay apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Workspace,
    Settings,
    Share,
}

#[derive(Default)]
pub struct Manager {
    pub open: bool,
    pub page: Page,
    pub benches: Vec<bench::Bench>,
    pub offline: Option<usize>,
    pub loaded: Option<Loaded>,
    pub suggested: Option<PathBuf>,
    pub preview: Option<Box<Preview>>,
    pub rebind: Option<usize>,
    pub query: String,
    pub message: Option<String>,
    pub saving: Option<Task>,
    pub tools: crate::view::Tools,
    dialog: Option<shell::DialogTask>,
    pub demo: Option<verlet_core::SessionId>,
    pub disconnect: Option<crate::SessionId>,
}

/// What a file holds. Builds name firmware in many ways, so the name only
/// decides for text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Firmware,
    Recording,
    Document,
}

impl Format {
    pub(super) fn of(path: &Path) -> Result<Self, String> {
        use std::io::Read;
        const ELF: &[u8] = b"\x7fELF";
        const MCAP: &[u8] = b"\x89MCAP";
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut start = Vec::new();
        crate::disk::open(path)
            .and_then(|f| f.take(8).read_to_end(&mut start))
            .map_err(|e| format!("Cannot open {name}. {e}"))?;
        if start.starts_with(ELF) {
            return Ok(Self::Firmware);
        }
        if start.starts_with(MCAP) {
            return Ok(Self::Recording);
        }
        // A .toml file with a syntax error should report that error.
        let named = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
        if named
            || storage::read(path)
                .is_ok_and(|t| toml::from_str::<toml::Table>(&t).is_ok_and(|t| !t.is_empty()))
        {
            return Ok(Self::Document);
        }
        Err(format!(
            "{name} is not a file that Verlet can open. Choose firmware (ELF), a recording (MCAP), or a workspace, experiment or parameter set (TOML)."
        ))
    }
}

enum Input {
    Workspace(Box<Loaded>, Option<PathBuf>),
    Recording(Box<crate::media::Decoded>),
    Parameters(Box<crate::parameters::sets::Document>),
    Experiment(PathBuf),
}

impl Input {
    fn document(path: PathBuf) -> Result<Self, String> {
        use crate::parameters::sets::Document as Set;
        if crate::experiment::manifest::is_manifest(&path) {
            return Ok(Self::Experiment(path));
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if name.ends_with(".verlet-params.toml") {
            return Set::open(&path).map(Box::new).map(Self::Parameters);
        }
        let text = storage::read(&path)?;
        // Save As accepts plain .toml names for all three formats.
        if !name.ends_with(".verlet.toml") {
            let fields = toml::from_str::<toml::Table>(&text).map_err(|e| e.to_string())?;
            if fields.contains_key("parameters") {
                return Set::parse(&text).map(Box::new).map(Self::Parameters);
            }
            if fields.contains_key("measurement") {
                return Ok(Self::Experiment(path));
            }
        }
        let loaded = Loaded::parse(path, text)?;
        let suggested = loaded.suggested_recording();
        Ok(Self::Workspace(Box::new(loaded), suggested))
    }
}

impl Desk {
    fn document_token(&self) -> Option<&Arc<()>> {
        self.bench()
            .map(|b| &b.token)
            .or_else(|| self.board().map(|a| &a.charts().document.token))
    }

    pub fn show_bench(&mut self, bench: bench::Bench) {
        self.enter_tab();
        if let Some(path) = bench.loaded.destination() {
            self.prefs
                .record(&path, crate::preferences::Kind::Workspace);
        }
        self.close_dashboard();
        self.media.selected = None;
        self.dashboard.offline = Some(self.dashboard.benches.len());
        self.dashboard.benches.push(bench);
        self.error = None;
    }

    pub fn review_workspace(&mut self, cx: &mut Cx<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        let Some(active) = self.board() else { return };
        if !matches!(active, Active::Live(w) if w.board.is_some()) {
            self.rebind_workspace();
            return;
        }
        let Some(mut loaded) = active.charts().document.loaded.clone() else {
            return;
        };
        let probe = match active {
            Active::Live(w) => w.board.as_ref().map(|b| b.selector.clone()),
            Active::Replay(_) => None,
        };
        let snapshot = active.snapshot(&loaded.path);
        self.dashboard.open = true;
        match snapshot {
            Ok(snapshot) => loaded.file = snapshot.file,
            Err(e) => {
                self.dashboard.message = Some(e);
                return;
            }
        }
        self.index_bench(loaded, probe, cx);
    }

    pub(super) fn index_bench(
        &mut self,
        loaded: Loaded,
        probe: Option<verlet_core::probe::ProbeSelector>,
        cx: &mut Cx<'_, Self>,
    ) {
        let mut tab = bench::Bench::loading(loaded.clone());
        tab.probe = probe;
        let token = tab.token.clone();
        self.show_bench(tab);
        self.opening = Some(crate::job::request(
            cx,
            async move {
                // An ELF may have no extension that names it, and a build may
                // have replaced it since the page read the document.
                #[cfg(target_family = "wasm")]
                for path in loaded.image_paths() {
                    shell::fetch(path).await;
                }
                bench::Bench::open(loaded)
            },
            move |app, result, _| {
                app.opening = None;
                let Some(tab) = app
                    .dashboard
                    .benches
                    .iter_mut()
                    .find(|b| Arc::ptr_eq(&b.token, &token))
                else {
                    return;
                };
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(mut b) => {
                        b.view_id = tab.view_id;
                        b.probe = tab.probe.take();
                        *tab = b;
                    }
                    Err(e) => {
                        for row in &mut tab.rows {
                            row.review = bench::Review::Blocked("Unavailable".into());
                        }
                        tab.error = Some(e)
                    }
                }
            },
        ));
    }

    pub fn locate_image(&mut self, key: String, cx: &mut Cx<'_, Self>) {
        let Some(token) = self.bench().map(|b| b.token.clone()) else {
            return;
        };
        let dialog = FileDialog::new().title("Locate firmware ELF");
        match shell::pick_file(cx, dialog, move |app, result, cx| {
            app.dashboard.dialog = None;
            if app.opening.is_some()
                || !app
                    .dashboard
                    .benches
                    .iter()
                    .any(|b| Arc::ptr_eq(&b.token, &token))
            {
                return;
            }
            match result {
                Ok(Some(path)) => {
                    app.opening = Some(cx.spawn_blocking(
                        move || crate::hardware::Image::indexed(path),
                        move |app, result, cx| {
                            cx.notify();
                            app.opening = None;
                            let Some(b) = app
                                .dashboard
                                .benches
                                .iter_mut()
                                .find(|b| Arc::ptr_eq(&b.token, &token))
                            else {
                                return;
                            };
                            match result.map_err(|e| e.to_string()).and_then(|r| r) {
                                Ok(image) => b.replace(&key, Arc::new(image)),
                                Err(e) => b.error = Some(e),
                            }
                        },
                    ));
                }
                Err(e) => app.error = Some(e.to_string()),
                Ok(None) => {}
            }
        }) {
            Ok(task) => self.dashboard.dialog = Some(task),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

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

    pub fn show_page(&mut self, page: Page) {
        self.dashboard.page = page;
        self.dashboard.message = None;
        self.dashboard.open = true;
    }

    pub fn close_dashboard(&mut self) {
        self.dashboard.tools = Default::default();
        self.back_to_sources();
        self.dashboard.open = false;
        self.dashboard.page = Page::Workspace;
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
        self.enter_tab();
        if let Some(path) = preview.loaded.destination() {
            self.prefs
                .record(&path, crate::preferences::Kind::Workspace);
        }
        self.dashboard.offline = None;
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

    pub fn pick_file(&mut self, cx: &mut Cx<'_, Self>) {
        self.error = None;
        // An extension filter would hide extensionless firmware from Rust builds.
        let dialog = FileDialog::new().title("Open a Verlet file, MCAP recording or ELF");
        match shell::pick_file(cx, dialog, |app, result, cx| match result {
            Ok(Some(path)) => app.open_path(path, cx),
            Err(e) => app.error = Some(e.to_string()),
            Ok(None) => {}
        }) {
            Ok(t) => t.detach(),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Launch arguments and the Open action have the same semantics.
    pub fn open_path(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
        cx.notify();
        self.error = None;
        // The page has not read a file that the service wrote.
        #[cfg(target_family = "wasm")]
        if self.opening.is_none() && !crate::disk::exists(&path) {
            let failed = format!("Cannot read {}", path.display());
            self.opening = Some(crate::job::request(
                cx,
                shell::fetch(path.clone()),
                move |app, found, cx| {
                    app.opening = None;
                    if matches!(found, Ok(true)) {
                        app.open_path(path, cx);
                    } else {
                        app.error = Some(failed);
                    }
                },
            ));
            return;
        }
        match Format::of(&path) {
            Ok(Format::Firmware) => self.load_elf(path, cx),
            Ok(Format::Recording) => self.load_recording(path, cx),
            Ok(Format::Document) => self.load_dashboard(path, false, cx),
            Err(e) => self.error = Some(e),
        }
    }

    pub fn locate_recording(&mut self, cx: &mut Cx<'_, Self>) {
        let token = self.document_token().cloned();
        let dialog = FileDialog::new()
            .title("Locate recording")
            .filter("MCAP", ["mcap"]);
        match shell::pick_file(cx, dialog, move |app, result, cx| match result {
            Ok(Some(path)) if same_tab(token.as_ref(), app.document_token()) => {
                app.load_dashboard(path, true, cx)
            }
            Err(e) => app.dashboard.message = Some(e.to_string()),
            _ => {}
        }) {
            Ok(t) => self.dashboard.dialog = Some(t),
            Err(e) => self.dashboard.message = Some(e.to_string()),
        }
    }

    pub fn load_dashboard(&mut self, path: PathBuf, recording: bool, cx: &mut Cx<'_, Self>) {
        self.load_saved_layout(path, None, recording, cx)
    }

    pub(super) fn load_saved_layout(
        &mut self,
        path: PathBuf,
        layout: Option<Layout>,
        recording: bool,
        cx: &mut Cx<'_, Self>,
    ) {
        if self.opening.is_some() {
            return;
        }
        self.dashboard.open = true;
        self.dashboard.message = None;
        let token = self.document_token().cloned();
        self.opening = Some(cx.spawn_blocking(
            move || {
                if recording {
                    Playback::decode(&path).map(Box::new).map(Input::Recording)
                } else {
                    let mut input = Input::document(path)?;
                    if let (Some(layout), Input::Workspace(loaded, suggested)) =
                        (layout, &mut input)
                    {
                        layout.apply_file(loaded);
                        *suggested = loaded.suggested_recording();
                    }
                    Ok(input)
                }
            },
            move |app, outcome, cx| {
                cx.notify();
                app.opening = None;
                let active = app.document_token();
                if !app.dashboard.open || !same_tab(token.as_ref(), active) {
                    return;
                }
                match outcome.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(Input::Parameters(doc)) => {
                        app.close_dashboard();
                        app.offline_sets.choose(Some(*doc));
                        app.offline_sets.show = true;
                    }
                    Ok(Input::Experiment(path)) => {
                        app.close_dashboard();
                        app.open_experiment(path, cx);
                    }
                    Ok(Input::Workspace(l, _)) if l.file.sources[0].hardware.is_some() => {
                        let probe = app.remembered_probe(&l);
                        app.index_bench(*l, probe, cx)
                    }
                    Ok(Input::Recording(p)) => {
                        app.preview_source(p.finish().map(Destination::Replay))
                    }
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

    pub fn save_dashboard_as(&mut self, cx: &mut Cx<'_, Self>) {
        self.suggest_dashboard_name("dashboard.verlet.toml", cx);
    }

    pub fn suggest_dashboard_name(&mut self, name: &str, cx: &mut Cx<'_, Self>) {
        let Some(token) = self.document_token().cloned() else {
            return;
        };
        let dialog = FileDialog::new()
            .title("Save workspace as")
            .filter("Verlet workspace", ["toml"])
            .file_name(name.to_owned());
        match shell::save_file(cx, dialog, move |app, result, cx| match result {
            Ok(Some(mut path)) => {
                if !same_tab(Some(&token), app.document_token()) {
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

    pub fn save_dashboard(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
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
        let Some(token) = self.document_token().cloned() else {
            return;
        };
        let (snapshot, previous) = if let Some(b) = self.bench() {
            if b.editing.is_some() {
                self.dashboard.message = Some("Apply or cancel the signal edit first".into());
                return;
            }
            (b.snapshot(&path), Some(b.loaded.clone()))
        } else if let Some(active) = self.board() {
            let snapshot = match active.snapshot(&path) {
                Ok(s) => s,
                Err(e) => {
                    self.dashboard.message = Some(e);
                    return;
                }
            };
            (snapshot, active.charts().document.loaded.clone())
        } else {
            return;
        };
        self.dashboard.message = None;
        self.dashboard.saving = Some(cx.spawn_blocking(
            move || snapshot.save(path, previous),
            move |app, outcome, cx| {
                cx.notify();
                app.dashboard.saving = None;
                if !same_tab(Some(&token), app.document_token()) {
                    return;
                }
                match outcome.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok((snapshot, loaded)) => {
                        app.prefs
                            .record(&loaded.path, crate::preferences::Kind::Workspace);
                        if let Some(b) = app.bench_mut() {
                            b.loaded = loaded;
                            b.dirty = false;
                        } else if let Some(doc) = app.document_mut() {
                            doc.names = snapshot.names;
                            doc.panels = snapshot.panels;
                            doc.draft = None;
                            doc.loaded = Some(loaded);
                        }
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

#[cfg(test)]
mod tests {
    use super::{Format, Input};

    #[test]
    fn open_goes_by_content_and_not_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        // Cargo and CMake write firmware without a known extension.
        for name in [
            "app", "app.elf", "app.axf", "app.out", "app-1.2", "app.toml",
        ] {
            let path = file(name, b"\x7fELF\x01\x01\x01\x00");
            assert_eq!(Format::of(&path), Ok(Format::Firmware), "{name}");
        }
        let run = file("run.bin", b"\x89MCAP0\r\n");
        assert_eq!(Format::of(&run), Ok(Format::Recording));
        for (name, text) in [("bench", "version = 1"), ("broken.toml", "= oops")] {
            let path = file(name, text.as_bytes());
            assert_eq!(Format::of(&path), Ok(Format::Document), "{name}");
        }
        for (name, text) in [("notes.txt", "hello there"), ("empty", "")] {
            let error = Format::of(&file(name, text.as_bytes())).unwrap_err();
            assert!(error.starts_with(name) && error.contains("ELF"), "{error}");
        }
        assert!(Format::of(&dir.path().join("gone")).is_err());
    }

    #[test]
    fn plain_toml_names_route_to_the_right_tool() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("custom.toml");
        let open = |text: &str| {
            std::fs::write(&plain, text).unwrap();
            Input::document(plain.clone()).unwrap()
        };
        assert!(matches!(
            open(include_str!("../../../../docs/examples/motor.verlet.toml")),
            Input::Workspace(..)
        ));
        assert!(matches!(
            open(include_str!(
                "../../../../docs/examples/chassis.verlet-params.toml"
            )),
            Input::Parameters(_)
        ));
        assert!(matches!(
            open(include_str!(
                "../../../../docs/examples/pi-gain-step.verlet-experiment.toml"
            )),
            Input::Experiment(_)
        ));
    }
}
