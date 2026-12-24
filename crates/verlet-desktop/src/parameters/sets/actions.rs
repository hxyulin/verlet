use super::*;
use crate::shell::{self, FileDialog};
use rxui::Context;
use std::path::PathBuf;
use verlet_core::tree::NodeRef;

#[derive(Clone, Copy)]
pub enum FileAction {
    Open,
    Compare,
    Save,
    SaveSuccessful,
}

impl FileAction {
    fn is_save(self) -> bool {
        matches!(self, Self::Save | Self::SaveSuccessful)
    }
}

// A file picker or read can finish after another tab becomes active.
#[derive(Clone)]
enum Destination {
    Offline,
    Tab(Weak<()>),
}

impl Destination {
    fn sets<'a>(&self, app: &'a mut Desk) -> Option<&'a mut Sets> {
        match self {
            Self::Offline => Some(&mut app.offline_sets),
            Self::Tab(token) => app
                .tabs
                .iter_mut()
                .find(|tab| token.ptr_eq(&Arc::downgrade(&tab.parameters.lifetime)))
                .map(|tab| &mut tab.parameters.sets),
        }
    }

    fn file(
        &self,
        app: &mut Desk,
        action: FileAction,
        mut path: PathBuf,
        cx: &mut Context<'_, Desk>,
    ) {
        let Some(sets) = self.sets(app) else { return };
        let save = if action.is_save() {
            if path.extension().is_none() {
                path.set_extension("verlet-params.toml");
            }
            if !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("toml"))
            {
                sets.message = Some("Use a .verlet-params.toml file name".into());
                return;
            }
            let doc = match action {
                FileAction::SaveSuccessful => sets.partial.as_ref().map(|p| &p.doc),
                _ => sets.current(),
            };
            let Some(doc) = doc else { return };
            Some(doc.clone())
        } else {
            None
        };
        let destination = self.clone();
        sets.message = None;
        sets.task = Some(cx.spawn_blocking(
            move || match save {
                Some(doc) => save_as(&doc, &path).map(|()| None),
                None => Document::open(&path).map(Some),
            },
            move |app, result, _| {
                let Some(sets) = destination.sets(app) else {
                    return;
                };
                sets.task = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(Some(doc)) if matches!(action, FileAction::Compare) => {
                        sets.comparison = Some(Observations::offline(doc));
                        sets.expanded = None;
                    }
                    Ok(Some(doc)) => sets.choose(Some(doc)),
                    Ok(None) => sets.message = Some("Saved parameter set".into()),
                    Err(e) => sets.message = Some(e),
                }
            },
        ));
    }
}

impl crate::Tab {
    /// The valid drafts as a set for this board and build. A review reads each
    /// active value again before it can write one.
    fn drafts_set(&self) -> Option<Document> {
        let session = &self.work.session;
        let build = session.firmware_identity();
        let parameters: Vec<_> = self
            .parameters
            .drafts()
            .map(|i| &self.parameters.rows[i])
            .filter(|row| row.spec.set_problem().is_none())
            .filter_map(Row::proposal)
            .collect();
        (!parameters.is_empty()).then(|| Document {
            version: 1,
            name: "Drafts".into(),
            source: Some(Source {
                target: Some(session.target().id.to_string()),
                elf_sha256: None,
                build_id: build.map(|id| verlet_core::elf::hex(&id.build_id)),
            }),
            parameters,
        })
    }
}

impl Desk {
    pub fn sets_mut(&mut self, offline: bool) -> &mut Sets {
        if offline {
            &mut self.offline_sets
        } else {
            &mut self.active().parameters.sets
        }
    }

    pub fn pick_set(&mut self, offline: bool, action: FileAction, cx: &mut Context<'_, Self>) {
        let destination = if offline {
            Destination::Offline
        } else {
            Destination::Tab(Arc::downgrade(&self.active().parameters.lifetime))
        };
        let sets = self.sets_mut(offline);
        if sets.busy() {
            return;
        }
        let dialog = FileDialog::new().filter("Verlet parameters", ["toml"]);
        let reply = move |app: &mut Desk,
                          result: Result<Option<PathBuf>, shell::DialogError>,
                          cx: &mut Context<'_, Self>| {
            let Some(sets) = destination.sets(app) else {
                return;
            };
            sets.dialog = None;
            match result {
                Ok(Some(path)) => destination.file(app, action, path, cx),
                Err(e) => sets.message = Some(e.to_string()),
                Ok(None) => {}
            }
        };
        let task = if action.is_save() {
            shell::save_file(
                cx,
                dialog
                    .title("Save parameter set as")
                    .file_name("baseline.verlet-params.toml"),
                reply,
            )
        } else {
            shell::pick_file(cx, dialog.title("Open parameter set"), reply)
        };
        match task {
            Ok(task) => sets.dialog = Some(task),
            Err(e) => sets.message = Some(e.to_string()),
        }
    }

    pub fn read_set(&mut self, purpose: Purpose, cx: &mut Context<'_, Self>) {
        let tab = self.active();
        let token = Arc::downgrade(&tab.parameters.lifetime);
        let drafts = (purpose == Purpose::Drafts).then(|| tab.drafts_set());
        let sets = &mut tab.parameters.sets;
        if sets.busy() || !tab.connected {
            return;
        }
        let (ids, name, proposals) = if purpose == Purpose::Capture {
            let name = sets.name.trim();
            if name.is_empty() {
                sets.message = Some("Provide a set name".into());
                return;
            }
            sets.partial = None;
            (
                sets.selected.iter().cloned().collect::<Vec<_>>(),
                name.to_owned(),
                None,
            )
        } else {
            let doc = match purpose {
                Purpose::Restore => sets.baseline.clone(),
                Purpose::Drafts => drafts.flatten(),
                Purpose::Undo => sets.report.as_ref().map(|r| r.undo()),
                Purpose::Remaining => sets
                    .report
                    .as_ref()
                    .filter(|r| r.purpose != Purpose::Undo)
                    .map(|r| r.remaining()),
                _ => sets.current().cloned(),
            };
            let Some(doc) = doc else { return };
            sets.review = None;
            sets.comparison = None;
            (
                doc.parameters.iter().map(|e| e.id.clone()).collect(),
                "Active".into(),
                Some(doc),
            )
        };
        let desired = proposals.clone();
        let session = tab.work.session.clone();
        let identity = session.firmware_identity();
        let session_id = tab.work.id;
        // Another tab can load a different image into the shared catalog.
        // Attribute the set to the definitions that supplied its values.
        let elf = tab.work.board.as_ref().and_then(|board| {
            let mut sources = ids.iter().filter_map(|id| {
                let id = id.parse::<CapabilityId>().ok()?;
                Some(&board.origins.get(&id)?.details.as_ref()?.fingerprint)
            });
            let first = sources.next()?;
            sources.all(|sha| sha == first).then(|| first.clone())
        });
        sets.message = None;
        sets.task = Some(job::request(
            cx,
            async move { observe(&session, elf, name, &ids, proposals.as_ref()).await },
            move |app, result, _| {
                let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| token.ptr_eq(&Arc::downgrade(&t.parameters.lifetime)))
                else {
                    return;
                };
                let sets = &mut tab.parameters.sets;
                sets.task = None;
                if !tab.connected
                    || tab.work.id != session_id
                    || tab.work.session.firmware_identity() != identity
                {
                    sets.message = Some("Attachment changed during read".into());
                    return;
                }
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(result) if purpose == Purpose::Capture => sets.captured(result),
                    Ok(result) if purpose == Purpose::Compare => sets.comparison = Some(result),
                    Ok(result) => match Review::new(
                        &tab.work.session,
                        purpose,
                        desired.expect("review document"),
                        result,
                        sets.report.as_ref(),
                    ) {
                        Ok(mut review) => {
                            if purpose == Purpose::Drafts {
                                review.select_changed();
                            }
                            sets.review = Some(review);
                            sets.results = false;
                            sets.search.clear();
                            sets.expanded = None;
                            sets.changed_only = true;
                        }
                        Err(e) => sets.message = Some(e),
                    },
                    Err(e) => sets.message = Some(e),
                }
            },
        ));
    }

    pub fn apply_set(&mut self, cx: &mut Context<'_, Self>) {
        let tuning = self.tuning.clone();
        let wake = self.inspect_wake.clone();
        let tab = self.active();
        let sets = &mut tab.parameters.sets;
        if sets.busy() || !tab.connected {
            return;
        }
        let Some(review) = sets.review.take() else {
            return;
        };
        let plan = match review.plan(&tab.work.session) {
            Ok(plan) => plan,
            Err(e) => {
                sets.message = Some(e);
                return;
            }
        };
        let progress = plan.progress();
        sets.progress = Some(progress.clone());
        sets.message = None;
        let lifetime = Arc::downgrade(&tab.parameters.lifetime);
        let endpoint = Endpoint {
            session: tab.work.session.clone(),
            remote: None,
            tuning,
            wake,
            lifetime: lifetime.clone(),
        };
        sets.task = Some(job::request(
            cx,
            async move { plan.run(&endpoint, &progress).await },
            move |app, result, _| {
                app.sync_parameters();
                if let Some(tab) = app
                    .tabs
                    .iter_mut()
                    .find(|t| lifetime.ptr_eq(&Arc::downgrade(&t.parameters.lifetime)))
                {
                    tab.parameters.settle();
                }
                let Some(sets) = Destination::Tab(lifetime).sets(app) else {
                    return;
                };
                sets.progress = None;
                sets.task = None;
                match result {
                    Ok(report) => {
                        sets.results = true;
                        sets.report = Some(report);
                        sets.changed_only = false;
                        sets.search.clear();
                    }
                    Err(e) => {
                        sets.message = Some(format!(
                            "Apply interrupted. Check active values before retrying. {e}"
                        ))
                    }
                }
            },
        ));
    }

    pub fn stage_set_entry(&mut self, id: &str) {
        let tab = self.active();
        let panel = &mut tab.parameters;
        let sets = &mut panel.sets;
        let Some(review) = &sets.review else { return };
        if sets.busy() || !tab.connected || !review.legacy || !review.current(&tab.work.session) {
            return;
        }
        let Some(row) = panel.rows.iter_mut().find(|r| r.spec.info.id == id) else {
            return;
        };
        let Some(diff) = review
            .desired
            .compare(Some(&review.active))
            .into_iter()
            .find(|r| r.id == id && r.decision == Decision::Changed)
        else {
            return;
        };
        if !row.stage(diff.other.unwrap().value(), diff.saved.unwrap().value()) {
            sets.message = Some("Finish the current edit before staging this value.".into());
            return;
        }
        sets.review = None;
        sets.show = false;
        let at = NodeRef::capability(row.spec.id.clone());
        let index = panel.rows.iter().position(|r| r.spec.info.id == id);
        panel.open(index);
        tab.show(&at);
        self.change_panels(|dock| dock.show(crate::docking::Panel::Tuning));
    }
}
