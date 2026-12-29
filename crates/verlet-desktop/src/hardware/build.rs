//! Build only by explicit user action. Reusing a selection never runs a command.
use super::{Desk, Image};
use crate::shell::{self, FileDialog};
use rxui::Cx;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use verlet_core::build::{Builder, Done, Job, OutputState, Recipe};

#[derive(Default)]
pub struct Form {
    pub recipe: Recipe,
    pub running: Option<Arc<AtomicBool>>,
    pub details: bool,
}

impl Form {
    pub fn cancel(&self) -> bool {
        if let Some(cancel) = &self.running {
            cancel.store(true, Ordering::Relaxed);
            shell::stop_build();
            true
        } else {
            false
        }
    }
    fn start(&mut self) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(cancel.clone());
        cancel
    }
}
impl Drop for Form {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Desk {
    pub fn open_build(&mut self) {
        let Some(s) = &mut self.setup else { return };
        if !s.editable() {
            return;
        }
        s.error = None;
        let form = Form {
            recipe: self.last_build.clone().unwrap_or_default(),
            running: None,
            details: false,
        };
        s.build = Some(form);
    }
    pub fn close_build(&mut self) {
        if let Some(s) = &mut self.setup
            && s.picker.is_none()
            && !s.build.as_ref().is_some_and(Form::cancel)
        {
            s.build = None;
            s.error = None;
        }
    }
    pub fn choose_project(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(|s| {
            s.idle() && s.build.as_ref().is_some_and(|form| form.running.is_none())
        }) {
            return;
        }
        let mut dialog = FileDialog::new().title("Choose a trusted firmware project folder");
        if let Some(last) = shell::last_project() {
            dialog = dialog.folder(last);
        }
        let task = shell::pick_folder(cx, dialog, |app, result, cx| {
            let Some(s) = &mut app.setup else { return };
            s.picker = None;
            match result {
                Ok(Some(path)) => app.discover_project(path, cx),
                Ok(None) => {}
                Err(e) => s.error = Some(e.to_string()),
            }
        });
        let s = self.setup.as_mut().unwrap();
        match task {
            Ok(task) => s.picker = Some(task),
            Err(e) => s.error = Some(e.to_string()),
        }
    }

    pub fn choose_output(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(|s| {
            s.idle() && s.build.as_ref().is_some_and(|form| form.running.is_none())
        }) {
            return;
        }
        let Some(s) = &mut self.setup else { return };
        let Some(form) = s.build.as_ref() else { return };
        let dialog = FileDialog::new()
            .title("Choose expected output ELF")
            .folder(&form.recipe.dir);
        let task = shell::pick_file(cx, dialog, |app, result, _| {
            let Some(s) = &mut app.setup else { return };
            s.picker = None;
            match result {
                Ok(Some(path)) => {
                    if let Some(form) = &mut s.build {
                        form.recipe.output = path.display().to_string();
                        s.error = None;
                    }
                }
                Ok(None) => {}
                Err(e) => s.error = Some(e.to_string()),
            }
        });
        match task {
            Ok(task) => s.picker = Some(task),
            Err(e) => s.error = Some(e.to_string()),
        }
    }

    pub fn discover_project(&mut self, dir: PathBuf, cx: &mut Cx<'_, Self>) {
        self.read_project(dir, None, cx)
    }
    pub fn read_project(&mut self, dir: PathBuf, builder: Option<Builder>, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(|s| {
            s.idle() && s.build.as_ref().is_some_and(|form| form.running.is_none())
        }) {
            return;
        }
        let Some(s) = &mut self.setup else { return };
        let Some(form) = &mut s.build else { return };
        let cancel = form.start();
        form.recipe = Recipe {
            dir: dir.clone(),
            ..Default::default()
        };
        s.error = None;
        let job = Job::Discover { dir, builder };
        s.busy = Some(shell::run_build(
            cx,
            job,
            cancel,
            |done| done,
            |app, done, _| {
                let Some(s) = app.finish_build_task() else {
                    return;
                };
                match done {
                    Ok(Done::Project(recipe, problem)) => {
                        s.build.as_mut().unwrap().recipe = *recipe;
                        s.error = problem;
                    }
                    Ok(Done::Failed(e)) | Err(e) => s.error = Some(e),
                    Ok(Done::Built(_)) => {}
                }
            },
        ));
    }

    fn finish_build_task(&mut self) -> Option<&mut super::Setup> {
        let s = self.setup.as_mut()?;
        s.busy = None;
        if s.build.as_mut()?.running.take()?.load(Ordering::Relaxed) {
            s.build = None;
            return None;
        }
        Some(s)
    }

    pub fn build_firmware(&mut self, cx: &mut Cx<'_, Self>) {
        if !self.setup.as_ref().is_some_and(|s| {
            s.idle() && s.build.as_ref().is_some_and(|form| form.running.is_none())
        }) {
            return;
        }
        let Some(s) = &mut self.setup else { return };
        let Some(form) = &mut s.build else { return };

        if let Err(e) = form.recipe.plan() {
            s.error = Some(e);
            return;
        }
        self.last_build = Some(form.recipe.clone());
        s.error = None;
        let cancel = form.start();
        let job = Job::Build(Box::new(form.recipe.clone()));
        s.busy = Some(shell::run_build(
            cx,
            job,
            cancel,
            |done| {
                let built = match done {
                    Done::Built(built) => built,
                    Done::Failed(e) => return Err(e),
                    Done::Project(..) => return Err("Expected a build".into()),
                };
                let mut image = Image::snapshot(built.path, &built.bytes)
                    .map_err(|e| format!("Cannot index built ELF: {e}\n{}", built.diagnostics))?;
                image.unchanged = built.state == OutputState::Unchanged;
                Ok((image, built.chip, built.forgotten))
            },
            |app, result, _| {
                let Some(s) = app.finish_build_task() else {
                    return;
                };
                match result.and_then(|r| r) {
                    Ok((image, chip, forgotten)) => {
                        s.build = None;
                        if s.chip.trim().is_empty()
                            && let Some(chip) = chip
                        {
                            s.chip = chip;
                        }
                        s.select_image(image);
                        if let Some(e) = forgotten {
                            s.error = Some(format!("ELF loaded. Could not remember target: {e}"));
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }
}
