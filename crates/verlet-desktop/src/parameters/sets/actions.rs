use super::*;
use rxui::{Context, FileDialog};
use std::path::PathBuf;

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
                Some(doc) => doc.save_as(&path).map(|()| None),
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
                          result: Result<Option<PathBuf>, rxui::DialogError>,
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
            cx.save_file(
                dialog
                    .title("Save parameter set as")
                    .file_name("baseline.verlet-params.toml"),
                reply,
            )
        } else {
            cx.pick_file(dialog.title("Open parameter set"), reply)
        };
        match task {
            Ok(task) => sets.dialog = Some(task),
            Err(e) => sets.message = Some(e.to_string()),
        }
    }

    pub fn read_set(&mut self, capture: bool, cx: &mut Context<'_, Self>) {
        let tab = self.active();
        let token = Arc::downgrade(&tab.parameters.lifetime);
        let sets = &mut tab.parameters.sets;
        if sets.busy() || !tab.connected {
            return;
        }
        let (ids, name, proposals) = if capture {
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
            let Some(doc) = sets.current().cloned() else {
                return;
            };
            sets.comparison = None;
            (
                doc.parameters.iter().map(|e| e.id.clone()).collect(),
                "Active".into(),
                Some(doc),
            )
        };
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
        sets.task = Some(cx.spawn_blocking(
            move || observe(&session, elf, name, &ids, proposals.as_ref()),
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
                    Ok(result) if capture => sets.captured(result),
                    Ok(result) => sets.comparison = Some(result),
                    Err(e) => sets.message = Some(e),
                }
            },
        ));
    }
}
