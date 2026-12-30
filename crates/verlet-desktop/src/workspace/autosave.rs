//! Private layout copies never replace the original file. Only a joined
//! session has an ID that can be used across desktop launches.
use super::*;
use crate::{Session, preferences::Kind};
use rxui::Cx;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use verlet_core::probe::ProbeSelector;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Layout {
    pub path: Option<PathBuf>,
    pub title: String,
    base: PathBuf,
    digest: Option<String>,
    session: Option<String>,
    /// The probe that last served this layout. Only the picker uses it.
    #[serde(default)]
    probe: Option<String>,
    text: String,
}

fn digest(text: &str) -> String {
    verlet_core::elf::hex(&Sha256::digest(text.as_bytes()))
}

impl Loaded {
    /// An untitled layout has a base for relative hints but no save destination.
    pub(crate) fn destination(&self) -> Option<PathBuf> {
        (!self.text.is_empty()).then(|| self.path.clone())
    }
}

impl Layout {
    fn capture(active: Active<'_>) -> Result<Self, String> {
        let doc = &active.charts().document;
        let loaded = doc.loaded.as_ref().filter(|l| !l.text.is_empty());
        let (session, title, base) = match active {
            Active::Live(w) => {
                let id = w
                    .session
                    .remote()
                    .filter(|r| r.outlives() && !w.session.closed())
                    .map(|_| w.id.to_string());
                let base = w
                    .board
                    .as_ref()
                    .and_then(|b| b.image.as_ref())
                    .map(|image| image.path.with_file_name("Live.verlet.toml"))
                    .unwrap_or_else(|| PathBuf::from("Live.verlet.toml"));
                (id, w.session.target().id.to_string(), base)
            }
            Active::Replay(p) => (None, p.name.clone(), p.path.with_extension("verlet.toml")),
        };
        let probe = match active {
            Active::Live(w) => w.board.as_ref().map(|b| b.selector.to_string()),
            Active::Replay(_) => None,
        };
        let base = loaded.map_or(base, |l| l.path.clone());
        let mut file = active.snapshot(&base)?.file;
        file.time_groups[0].span_us = active.span().clamp(100_000, 10_000_000);
        let (path, digest) = match (loaded, active) {
            (Some(l), _) => (Some(l.path.clone()), Some(digest(&l.text))),
            (None, Active::Replay(p)) => (Some(p.path.clone()), Some(p.sha256.clone())),
            _ => (None, None),
        };
        let text = toml::to_string(&file).map_err(|e| e.to_string())?;
        if text.len() > 2 * 1024 * 1024 {
            return Err("Layout exceeds 2 MiB".into());
        }
        let absolute = |p: PathBuf| crate::disk::absolute(p).map_err(|e| e.to_string());
        Ok(Self {
            path: path.map(absolute).transpose()?,
            title,
            session,
            probe,
            base: absolute(base)?,
            digest,
            text,
        })
    }

    /// Whether a later start can join its session again.
    pub(crate) fn resumes(&self) -> bool {
        self.session.is_some()
    }

    /// The same layout without its document, which a new page may not read.
    #[cfg(any(test, target_family = "wasm"))]
    pub(crate) fn untitled(mut self) -> Self {
        (self.path, self.digest) = (None, None);
        self
    }

    fn document(&self) -> Result<Loaded, String> {
        let text = if let Some(path) = &self.path {
            let text = storage::read(path)?;
            if Some(digest(&text)) != self.digest {
                return Err(
                    "The workspace changed on disk. Open it again to use the new version.".into(),
                );
            }
            text
        } else {
            String::new()
        };
        Ok(Loaded {
            path: self.base.clone(),
            text,
            file: File::parse(&self.text)?,
        })
    }

    pub(crate) fn rejoin(&self, session: Session, desk: &Desk) -> Result<Tab, String> {
        let w = Workspace::empty(session)?;
        let loaded = self.document()?;
        if self.session.as_deref() != Some(&w.id.to_string())
            || w.session.remote().is_none_or(|r| !r.outlives())
            || loaded.file.sources[0].target.as_deref() != Some(w.session.target().id.as_str())
        {
            return Err("The previous session ended. Choose a source for the saved layout.".into());
        }
        let mut preview = Preview::new(loaded, Destination::Live(w))?;
        preview.restore(&desk.pump, MAX_ROWS.saturating_sub(desk.count()))?;
        let Destination::Live(work) = preview.target else {
            unreachable!()
        };
        desk.pump.track_firmware(&work.session)?;
        Ok(Tab::from_workspace(work))
    }

    pub(super) fn apply_file(&self, loaded: &mut Loaded) {
        if self.digest.as_deref() == Some(&digest(&loaded.text))
            && let Ok(file) = File::parse(&self.text)
        {
            loaded.file = file;
        }
    }

    pub(crate) fn apply_replay(&self, replay: &mut Playback, desk: &Desk) -> Result<(), String> {
        if self.digest.as_deref() != Some(&replay.sha256) {
            return Ok(());
        }
        let loaded = Loaded {
            path: self.base.clone(),
            file: File::parse(&self.text)?,
            text: String::new(),
        };
        let mut preview = Preview::new(loaded, Destination::Replay(replay.another_view()?))?;
        preview.restore(&desk.pump, MAX_ROWS)?;
        let Destination::Replay(restored) = preview.target else {
            unreachable!()
        };
        *replay = restored;
        Ok(())
    }
}

impl Desk {
    /// The probe that served this workspace last on this computer.
    pub(super) fn remembered_probe(&self, loaded: &Loaded) -> Option<ProbeSelector> {
        let path = loaded
            .destination()
            .and_then(|p| crate::disk::absolute(p).ok());
        let layout = self.prefs.layouts.iter().find(|l| l.path == path)?;
        layout.probe.as_ref()?.parse().ok()
    }

    pub(crate) fn remember_layout(&mut self) {
        if !self.prefs.remember || self.on_home() || self.dashboard.saving.is_some() {
            return;
        }
        let Some(active) = self.board() else { return };
        let mut layout = match Layout::capture(active) {
            Ok(layout) => layout,
            Err(e) => {
                self.prefs.error = Some(format!("Cannot save the current layout. {e}"));
                return;
            }
        };
        if matches!(active, Active::Live(_) if !self.tabs[self.current].connected) {
            layout.session = None;
        }
        if self.prefs.layouts.first() == Some(&layout) {
            return;
        }
        self.prefs.layouts.retain(|l| l.path != layout.path);
        // Removing this entry later must not reactivate a previously joined session.
        for previous in &mut self.prefs.layouts {
            previous.session = None;
        }
        self.prefs.layouts.insert(0, layout);
        self.prefs.save();
    }

    pub(crate) fn forget_resume(&mut self) {
        if let Some(layout) = self.prefs.layouts.first_mut()
            && layout.session.take().is_some()
        {
            self.prefs.save();
        }
    }

    /// Show the session that a viewer joined. Tabs that lost it continue, and
    /// their histories start over. Another session opens beside them.
    #[cfg(any(test, target_family = "wasm"))]
    pub(crate) fn resume_viewer(&mut self, session: Session) -> Result<(), String> {
        let lost: Vec<_> = (0..self.tabs.len())
            .filter(|&i| !self.tabs[i].connected && Some(self.tabs[i].work.id) == session.id())
            .collect();
        if lost.is_empty() {
            // A page that loads again finds the layout it saved.
            let saved = self.prefs.layouts.first().cloned();
            if self.tabs.is_empty()
                && let Some(tab) = saved.and_then(|l| l.rejoin(session.clone(), self).ok())
            {
                self.tabs.push(tab);
                self.current = 0;
                self.enter_tab();
                return Ok(());
            }
            return self.accept_service(session);
        }
        for i in lost {
            let mut layout = Layout::capture(Active::Live(&self.tabs[i].work))?;
            layout.session = session.id().map(|id| id.to_string());
            self.tabs[i] = layout.rejoin(session.clone(), self)?;
        }
        Ok(())
    }

    /// Join the gateway's session again after its link broke.
    #[cfg(target_family = "wasm")]
    pub(crate) fn rejoin_served(&mut self, cx: &mut Cx<'_, Self>) {
        let sid = self.active().work.id;
        self.opening = Some(crate::job::request(
            cx,
            Session::join_served(),
            move |desk, result, _| {
                desk.opening = None;
                let result = result.map_err(|e| e.to_string()).and_then(|s| s);
                if let Err(e) = result.and_then(|s| desk.resume_viewer(s))
                    && let Some(tab) = desk.tabs.iter_mut().find(|t| t.work.id == sid)
                {
                    tab.error = Some(format!("Could not rejoin. {e}"));
                }
            },
        ));
    }

    pub(crate) fn schedule_layout_save(&mut self, cx: &mut Cx<'_, Self>) {
        self.layout_timer = Some(cx.after(web_time::Duration::from_secs(10), |app, cx| {
            app.remember_layout();
            app.schedule_layout_save(cx);
        }));
    }

    pub(crate) fn resume_last(&mut self, cx: &mut Cx<'_, Self>) {
        let Some(layout) = self.prefs.layouts.first() else {
            return;
        };
        let Some(id) = layout
            .session
            .as_ref()
            .and_then(|s| s.parse::<verlet_client::SessionId>().ok())
        else {
            return;
        };
        let layout = layout.clone();
        #[cfg(target_family = "wasm")]
        let document = layout.path.clone();
        self.opening = Some(crate::job::request(
            cx,
            async move {
                #[cfg(target_family = "wasm")]
                if let Some(path) = document {
                    crate::shell::fetch(path).await;
                }
                Session::resume(id).await
            },
            move |desk, outcome, cx| {
                desk.opening = None;
                if !desk.on_home()
                    || !desk.prefs.remember
                    || desk.prefs.layouts.first() != Some(&layout)
                {
                    return;
                }
                #[cfg(target_family = "wasm")]
                let layout = match &layout.path {
                    Some(path) if !crate::disk::exists(path) => layout.untitled(),
                    _ => layout,
                };
                let result = outcome
                    .map_err(|e| e.to_string())
                    .and_then(|s| s)
                    .and_then(|s| s.map(|s| layout.rejoin(s, desk)).transpose());
                match result {
                    Ok(Some(tab)) => {
                        desk.enter_tab();
                        desk.current = desk.tabs.len();
                        desk.tabs.push(tab);
                        desk.follow_recording(cx);
                    }
                    Ok(None) => {}
                    Err(e) => desk.error = Some(format!("Could not resume the last session. {e}")),
                }
            },
        ));
    }

    pub(crate) fn open_recent(&mut self, path: PathBuf, kind: Kind, cx: &mut Cx<'_, Self>) {
        let layout = self
            .prefs
            .layouts
            .iter()
            .find(|l| l.path.as_ref() == Some(&path))
            .cloned();
        match (layout, kind) {
            (Some(layout), Kind::Recording) => self.load_replay_layout(path, Some(layout), cx),
            (Some(layout), Kind::Workspace) => {
                self.load_saved_layout(path, Some(layout), false, cx)
            }
            _ => self.open_path(path, cx),
        }
    }

    pub(crate) fn open_last_layout(&mut self, cx: &mut Cx<'_, Self>) {
        let Some(layout) = self.prefs.layouts.iter().find(|l| l.path.is_none()) else {
            return;
        };
        match layout.document() {
            Ok(doc) if doc.file.sources[0].hardware.is_some() => {
                let probe = self.remembered_probe(&doc);
                self.index_bench(doc, probe, cx)
            }
            Ok(doc) => {
                self.show_page(Page::Workspace);
                self.dashboard.loaded = Some(doc);
                self.dashboard.preview = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docking::Panel;
    use crate::tests::{demo_desk, sample_file};

    #[test]
    fn remember_an_untitled_layout_but_never_make_it_a_save_destination() {
        let mut desk = demo_desk();
        let w = &mut desk.active().work;
        w.span = 2_000_000;
        w.charts.document.dock.toggle_browser();
        let visible = w.charts.document.dock.visible(Panel::Browser);
        desk.remember_layout();
        desk.remember_layout();
        assert_eq!(desk.prefs.layouts.len(), 1);
        let saved = desk.prefs.layouts.first().unwrap();
        assert_eq!(saved.session, None);
        let doc = saved.document().unwrap();
        assert!(doc.destination().is_none());
        desk.dashboard.loaded = Some(doc);
        desk.preview_active();
        desk.apply_workspace();
        assert_eq!(desk.tabs.len(), 2);
        let w = &desk.tabs[1].work;
        assert_eq!(w.charts.document.dock.visible(Panel::Browser), visible);
        assert_eq!(w.span, 2_000_000);
        assert_eq!(w.rows.len(), 2);
        assert!(desk.prefs.recent.is_empty());
        desk.prefs.set_remember(false);
        desk.remember_layout();
        assert!(desk.prefs.layouts.is_empty());
    }

    #[test]
    fn save_as_at_the_layout_base_never_overwrites_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Live.verlet.toml");
        let mut desk = demo_desk();
        desk.remember_layout();
        let mut layout = desk.prefs.layouts[0].clone();
        layout.base = path.clone();
        let save = || {
            desk.board()
                .unwrap()
                .snapshot(&path)
                .unwrap()
                .save(path.clone(), Some(layout.document().unwrap()))
        };
        save().unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(save().is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "");
    }

    #[test]
    fn new_workspace_contents_win_over_a_remembered_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.verlet.toml");
        let mut desk = demo_desk();
        let (_, loaded) = desk
            .board()
            .unwrap()
            .snapshot(&path)
            .unwrap()
            .save(path.clone(), None)
            .unwrap();
        desk.active().work.charts.document.loaded = Some(loaded);
        desk.active().work.span = 2_500_000;
        desk.prefs.record(&path, Kind::Workspace);
        let before = std::fs::read_to_string(&path).unwrap();
        desk.remember_layout();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let layout = &desk.prefs.layouts[0];
        assert_eq!(
            layout.document().unwrap().file.time_groups[0].span_us,
            2_500_000
        );
        std::fs::write(&path, format!("# changed\n{before}")).unwrap();
        let mut changed = Loaded::open(path).unwrap();
        let original = changed.file.clone();
        layout.apply_file(&mut changed);
        assert_eq!(changed.file, original);
        assert!(layout.document().is_err());
    }

    #[test]
    fn restore_only_the_same_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.mcap");
        sample_file(&path);
        let mut desk = demo_desk();
        let mut replay = Playback::open(&path).unwrap();
        replay.span = 1_500_000;
        desk.media.files.push(replay);
        desk.media.selected = Some(0);
        desk.prefs.record(&path, Kind::Recording);
        desk.remember_layout();
        let saved = &desk.prefs.layouts[0];
        let mut other = Playback::open(&path).unwrap();
        saved.apply_replay(&mut other, &desk).unwrap();
        assert_eq!(other.span, 1_500_000);
        other.sha256 = "different file".to_owned();
        other.span = 300_000;
        saved.apply_replay(&mut other, &desk).unwrap();
        assert_eq!(other.span, 300_000);
        desk.prefs.recent.clear();
        desk.prefs.save();
        assert!(desk.prefs.layouts.is_empty());
    }
}
