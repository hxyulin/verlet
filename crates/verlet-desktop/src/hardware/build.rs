//! Build only by explicit user action. Reusing a selection never runs a command.
use super::{Desk, Image};
use crate::shell::{self, FileDialog};
use rxui::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use verlet_core::build::{
    self, Builder, OutputState, Plan, Polyfw, Preset,
    cargo::{self, Binary, Options},
};

#[derive(Clone, Default)]
pub struct Recipe {
    pub dir: PathBuf,
    pub builders: Vec<Builder>,
    pub builder: Option<Builder>,
    pub binaries: Vec<Binary>,
    pub selected: Option<usize>,
    pub options: Options,
    pub polyfw: Option<Polyfw>,
    pub presets: BTreeMap<String, Preset>,
    pub name: String,
    pub vars: BTreeMap<String, String>,
    pub command: String,
    pub output: String,
}

// Remember target identities, never executable commands, free-form variables or environment values.
#[derive(Serialize, Deserialize)]
struct Selection {
    dir: PathBuf,
    builder: Builder,
    name: String,
    binary: Option<(String, String)>,
    options: Options,
    #[serde(default)]
    choices: BTreeMap<String, String>,
}

fn history_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Verlet"));
    #[cfg(not(windows))]
    let base = std::env::home_dir().map(|p| p.join(".local/state/verlet"));
    base.map(|p| p.join("builds.json"))
}

fn history() -> Vec<Selection> {
    if cfg!(test) {
        return vec![];
    }
    history_path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl Recipe {
    fn remember(&self) -> std::io::Result<()> {
        let Some(builder) = self.builder else {
            return Ok(());
        };
        if cfg!(test) || builder == Builder::Command {
            return Ok(());
        }
        let Some(path) = history_path() else {
            return Ok(());
        };
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        std::fs::create_dir_all(parent)?;
        let mut saved = history();
        saved.retain(|s| s.dir != self.dir);
        let choices = self
            .presets
            .get(&self.name)
            .map(|p| {
                self.vars
                    .iter()
                    .filter(|(k, _)| !p.vars[*k].choices().is_empty())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        saved.insert(
            0,
            Selection {
                choices,
                dir: self.dir.clone(),
                builder,
                name: self.name.clone(),
                binary: self.binary().map(|b| (b.package.clone(), b.bin.clone())),
                options: self.options.clone(),
            },
        );
        saved.truncate(8);
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut tmp, &saved)?;
        tmp.persist(path)?;
        Ok(())
    }

    pub fn binary(&self) -> Option<&Binary> {
        self.selected.and_then(|i| self.binaries.get(i))
    }

    pub fn choose(&mut self, name: String) {
        self.name = name;
        self.output.clear();
        self.vars.clear();
        if let Some(preset) = self.presets.get(&self.name) {
            self.vars = preset
                .vars
                .iter()
                .map(|(k, v)| (k.clone(), v.initial()))
                .collect();
        }
        if let Some(fw) = self
            .polyfw
            .as_ref()
            .and_then(|p| p.firmwares.get(&self.name))
            && !fw.artifacts.contains_key(&self.options.profile)
        {
            self.options.profile = "dev".into();
        }
    }

    fn load(&mut self, saved: Option<&Selection>, cancel: &AtomicBool) -> Result<(), String> {
        let saved = saved.filter(|s| Some(s.builder) == self.builder);
        match self.builder {
            Some(Builder::Cargo) => {
                self.binaries = cargo::discover(&self.dir, false, cancel)?;
                if let Some(s) = saved
                    && let Some((pkg, bin)) = &s.binary
                {
                    self.selected = self
                        .binaries
                        .iter()
                        .position(|b| &b.package == pkg && &b.bin == bin);
                    if self.selected.is_some() {
                        self.options = s.options.clone()
                    }
                } else if self.binaries.len() == 1 {
                    self.selected = Some(0)
                }
            }
            Some(Builder::Polyfw) => {
                let project = Polyfw::discover(&self.dir, cancel)?;
                let name = saved
                    .map(|s| s.name.clone())
                    .or_else(|| project.saved_selection.as_ref().map(|s| s.firmware.clone()))
                    .filter(|n| project.firmwares.contains_key(n))
                    .or_else(|| only(&project.firmwares))
                    .unwrap_or_default();
                self.options.profile = saved
                    .map(|s| s.options.profile.clone())
                    .or_else(|| {
                        project
                            .saved_selection
                            .as_ref()
                            .filter(|s| s.firmware == name)
                            .and_then(|s| s.profile.clone())
                    })
                    .unwrap_or_else(|| "dev".into());
                self.polyfw = Some(project);
                self.choose(name);
            }
            Some(Builder::Custom) => {
                self.presets = build::presets(&self.dir)?;
                let name = saved
                    .map(|s| s.name.clone())
                    .filter(|n| self.presets.contains_key(n))
                    .or_else(|| only(&self.presets))
                    .unwrap_or_default();
                self.choose(name);
                if let Some(saved) = saved
                    && saved.name == self.name
                    && let Some(p) = self.presets.get(&self.name)
                {
                    for (k, v) in &saved.choices {
                        if p.vars.get(k).is_some_and(|var| var.choices().contains(v)) {
                            self.vars.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn plan(&self) -> Result<Plan, String> {
        let output = (!self.output.is_empty()).then(|| Path::new(&self.output));
        match self.builder {
            Some(Builder::Cargo) => Ok(Plan::cargo(
                &self.dir,
                self.binary().ok_or("Choose a binary")?,
                &self.options,
            )),
            Some(Builder::Polyfw) => self.polyfw.as_ref().ok_or("Refresh the project")?.plan(
                &self.dir,
                &self.name,
                &self.options.profile,
            ),
            Some(Builder::Custom) => self
                .presets
                .get(&self.name)
                .ok_or("Choose a preset")?
                .plan(&self.dir, &self.vars, output),
            Some(Builder::Command) => Plan::command(
                &self.dir,
                shlex::split(&self.command).ok_or("Check command quotes and escapes")?,
                output.ok_or("Enter an output ELF path")?,
            ),
            None => Err("Choose a project".into()),
        }
    }
}

fn only<T>(map: &BTreeMap<String, T>) -> Option<String> {
    map.keys().next().filter(|_| map.len() == 1).cloned()
}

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
    pub fn choose_project(&mut self, cx: &mut Context<'_, Self>) {
        let mut dialog = FileDialog::new().title("Choose a trusted firmware project folder");
        if let Some(last) = history().first() {
            dialog = dialog.directory(&last.dir)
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

    pub fn choose_output(&mut self, cx: &mut Context<'_, Self>) {
        let Some(s) = &mut self.setup else { return };
        let Some(form) = s.build.as_ref() else { return };
        let dialog = FileDialog::new()
            .title("Choose expected output ELF")
            .directory(&form.recipe.dir);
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

    pub fn discover_project(&mut self, dir: PathBuf, cx: &mut Context<'_, Self>) {
        self.read_project(dir, None, cx)
    }
    pub fn read_project(
        &mut self,
        dir: PathBuf,
        builder: Option<Builder>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(s) = &mut self.setup else { return };
        let Some(form) = &mut s.build else { return };
        let cancel = form.start();
        let builders = Builder::available(&dir);
        let saved = history().into_iter().find(|s| s.dir == dir);
        let builder = builder
            .or_else(|| saved.as_ref().map(|s| s.builder))
            .filter(|b| builders.contains(b))
            .unwrap_or(builders[0]);
        let mut recipe = Recipe {
            dir,
            builders,
            builder: Some(builder),
            ..Default::default()
        };
        form.recipe = recipe.clone();
        s.error = None;
        s.busy = Some(cx.spawn_blocking(
            move || {
                recipe.load(saved.as_ref(), &cancel)?;
                Ok::<_, String>(recipe)
            },
            |app, result, _| {
                let Some(s) = app.finish_build_task() else {
                    return;
                };
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(recipe) => s.build.as_mut().unwrap().recipe = recipe,
                    Err(e) => s.error = Some(e),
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

    pub fn build_firmware(&mut self, cx: &mut Context<'_, Self>) {
        let Some(s) = &mut self.setup else { return };
        let Some(form) = &mut s.build else { return };
        if s.busy.is_some() || s.picker.is_some() {
            return;
        }
        let plan = match form.recipe.plan() {
            Ok(plan) => plan,
            Err(e) => {
                s.error = Some(e);
                return;
            }
        };
        self.last_build = Some(form.recipe.clone());
        s.error = None;
        let cancel = form.start();
        s.busy = Some(cx.spawn_blocking(
            move || {
                let built = plan.build(&cancel)?;
                let mut image = Image::snapshot(built.path, &built.bytes)
                    .map_err(|e| format!("Cannot index built ELF: {e}\n{}", built.diagnostics))?;
                image.unchanged = built.state == OutputState::Unchanged;
                Ok::<_, String>((image, plan.chip))
            },
            |app, result, _| {
                let Some(s) = app.finish_build_task() else {
                    return;
                };
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok((image, chip)) => {
                        let saved = s.build.take().unwrap().recipe.remember();
                        if s.chip.trim().is_empty()
                            && let Some(chip) = chip
                        {
                            s.chip = chip
                        }
                        s.select_image(image);
                        if let Err(e) = saved {
                            s.error = Some(format!("ELF loaded. Could not remember target: {e}"))
                        }
                    }
                    Err(e) => s.error = Some(e),
                }
            },
        ));
    }
}
