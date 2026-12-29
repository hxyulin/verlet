//! The comparison a window holds, and the file work behind its dialog.
//! Opening, locating and saving read and write files only. No action here
//! opens a session, a device or an ELF.
use super::{
    Comparison, Draft, Method, Roles, Run, Scan, Source, compare,
    manifest::{self, AnchorFile, Manifest, RunFile, Saved, SetRef},
    scan,
};
use crate::shell::{self, DialogError, FileDialog};
use crate::{
    Desk,
    model::Snapshot,
    parameters::sets::{Compare, Decision, Document, Observations},
    plot::Window,
};
use rxui::Cx;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use verlet_core::WatchEvent;

pub struct File {
    pub source: Arc<Source>,
    /// Absent while a scan runs or the settings are invalid.
    pub scan: Option<Result<Arc<Scan>, String>>,
}

pub enum Place {
    /// Index into the experiment's recordings.
    File(usize),
    /// The saved recording is absent or its bytes changed. The saved run is
    /// kept as written until the operator locates the file or replaces the run.
    Missing { saved: Box<RunFile>, reason: String },
}

/// A parameter set the operator supplied after the fact. It shows what a
/// file holds. It cannot establish what the controller used.
pub struct SetFile {
    pub path: PathBuf,
    /// The path as the manifest names it.
    pub hint: String,
    pub sha256: String,
    /// The parsed set, or why it is unavailable. Signal analysis continues.
    pub document: Result<Document, String>,
}

/// The baseline or the candidate.
pub struct Slot {
    pub place: Place,
    /// Sequence and source time of the anchor sample on its channel.
    pub sequence: u64,
    pub time_us: u64,
    /// Absent while a scan runs. An error says why the anchor is no step.
    pub run: Option<Result<Run, String>>,
    pub note: String,
    pub set: Option<SetFile>,
}

/// Both runs on one relative time axis. Zero sits `pre_us` after the start.
pub struct View {
    pub window: Window,
    pub pre_us: u64,
    /// Baseline response, candidate response, then the command.
    pub traces: [Option<Snapshot>; 3],
}

impl View {
    fn new(runs: [Option<&Run>; 2]) -> Option<Self> {
        let before = |r: &Run| r.step.time_us - r.window[0];
        let pre_us = runs.iter().flatten().map(|r| before(r)).max()?;
        let post_us = runs
            .iter()
            .flatten()
            .map(|r| r.window[1] - r.step.time_us)
            .max()?;
        let shifted = |events: &[WatchEvent], run: &Run| {
            let shift = |us: &mut u64| *us = *us + pre_us - run.step.time_us;
            Snapshot::new(
                events
                    .iter()
                    .cloned()
                    .map(|mut event| {
                        match &mut event {
                            WatchEvent::Sample(sample) => shift(&mut sample.time_us),
                            WatchEvent::Gap { time_us, .. } => shift(time_us),
                        }
                        event
                    })
                    .collect(),
            )
        };
        let [baseline, candidate] = runs;
        Some(Self {
            window: Window {
                start: 0,
                span: (pre_us + post_us).max(1),
            },
            pre_us,
            traces: [
                baseline.map(|r| shifted(&r.response, r)),
                candidate.map(|r| shifted(&r.response, r)),
                candidate.or(baseline).map(|r| shifted(&r.command, r)),
            ],
        })
    }
}

#[derive(Default)]
pub struct Experiment {
    pub show: bool,
    pub name: String,
    pub draft: Draft,
    /// The form as it was last scanned.
    pub applied: Option<Draft>,
    pub method: Option<Method>,
    /// Why the form cannot be applied.
    pub problem: Option<String>,
    pub roles: Option<Roles>,
    pub files: Vec<File>,
    /// The recording whose steps are listed.
    pub viewing: usize,
    pub steps: rxui::ScrollHandle,
    /// The response has trial evidence beside it, so marked trials are offered.
    pub marked: bool,
    /// Baseline, then candidate.
    pub slots: [Option<Slot>; 2],
    pub overlay: Option<View>,
    pub details: bool,
    pub adjusting: bool,
    pub hover: Option<f64>,
    pub saved: Option<Saved>,
    pub dirty: bool,
    pub message: Option<String>,
    /// The manifest was measured by rules this version does not know.
    pub unsupported: Option<u32>,
    generation: Arc<()>,
    task: Option<rxui::Task>,
    loading: Option<rxui::Task>,
}

/// What a scan of every recording produced.
struct Scanned {
    /// The level the scan used when the form left it blank.
    level: Option<String>,
    marked: bool,
    method: Result<Method, String>,
    scans: Vec<Result<Scan, String>>,
}

/// Middle of the command's range, as a starting level for the form.
fn midrange(source: &Source, roles: &Roles) -> Option<String> {
    let channel = source.find(roles.command.as_ref()?)?;
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for (_, value) in source.events(channel).iter().filter_map(super::sample) {
        low = low.min(value);
        high = high.max(value);
    }
    (low < high).then(|| ((low + high) / 2.).to_string())
}

fn work(sources: Vec<Arc<Source>>, roles: Roles, mut draft: Draft) -> Scanned {
    let mut level = None;
    if !draft.trial && draft.fields[0].trim().is_empty() {
        level = sources.first().and_then(|s| midrange(s, &roles));
        if let Some(level) = &level {
            draft.fields[0] = level.clone();
        }
    }
    let method = if draft.trial || roles.command.is_some() {
        draft.method()
    } else {
        Err("Choose the command signal.".into())
    };
    let scans = match &method {
        Ok(method) => sources.iter().map(|s| scan(s, &roles, method)).collect(),
        Err(_) => Vec::new(),
    };
    Scanned {
        level,
        marked: sources.iter().any(|s| {
            s.find(&roles.response)
                .is_some_and(|c| s.trial_fields(c).is_some())
        }),
        method,
        scans,
    }
}

/// A manifest and the files it names, as far as they resolve.
struct Opened {
    manifest: Manifest,
    saved: Saved,
    sources: Vec<Arc<Source>>,
    /// Per run: its recording's index or why it is unavailable, and its set.
    runs: Vec<(Result<usize, String>, Option<SetFile>)>,
}

fn set_file(path: PathBuf, hint: String, expected: Option<&str>) -> SetFile {
    use sha2::{Digest, Sha256};
    let mut sha256 = expected.unwrap_or_default().to_owned();
    let document = crate::workspace::read_toml(&path).and_then(|text| {
        let actual = verlet_core::elf::hex(&Sha256::digest(text.as_bytes()));
        if expected.is_some_and(|saved| saved != actual) {
            return Err("changed since the experiment was saved".into());
        }
        sha256 = actual;
        Document::parse(&text)
    });
    SetFile {
        path,
        sha256,
        hint,
        document,
    }
}

fn open(path: &Path) -> Result<Opened, String> {
    let (manifest, saved) = Manifest::open(path)?;
    let mut sources: Vec<Arc<Source>> = Vec::new();
    let runs = std::iter::once(&manifest.baseline)
        .chain(&manifest.candidate)
        .map(|run| {
            let source = (|| {
                let file = crate::workspace::resolve(path, &run.recording)
                    .ok_or_else(|| format!("{} is not beside the experiment", run.recording))?;
                let index = match sources.iter().position(|s| s.path == file) {
                    Some(index) => index,
                    None => {
                        sources.push(Arc::new(Source::open(&file)?));
                        sources.len() - 1
                    }
                };
                if sources[index].sha256 != run.sha256 {
                    return Err(format!(
                        "{} changed since the experiment was saved",
                        run.recording
                    ));
                }
                run.verify(&sources[index])?;
                Ok(index)
            })();
            let set =
                run.set
                    .as_ref()
                    .map(|set| match crate::workspace::resolve(path, &set.path) {
                        Some(file) => set_file(file, set.path.clone(), Some(&set.sha256)),
                        None => SetFile {
                            path: PathBuf::from(&set.path),
                            hint: set.path.clone(),
                            sha256: set.sha256.clone(),
                            document: Err("not found beside the experiment".into()),
                        },
                    });
            (source, set)
        })
        .collect();
    Ok(Opened {
        manifest,
        saved,
        sources,
        runs,
    })
}

impl Experiment {
    pub fn busy(&self) -> bool {
        self.task.is_some() || self.loading.is_some()
    }

    /// A run that resolved to a step. It may still be excluded from measurement.
    pub fn run(&self, slot: usize) -> Option<&Run> {
        self.slots[slot].as_ref()?.run.as_ref()?.as_ref().ok()
    }

    pub fn comparison(&self) -> Option<Comparison> {
        let method = self.method.as_ref()?;
        Some(compare([self.run(0), self.run(1)], method))
    }

    pub fn scan(&self) -> Option<&Result<Arc<Scan>, String>> {
        self.files.get(self.viewing)?.scan.as_ref()
    }

    /// The step of the listed recording that a slot holds.
    pub fn chosen(&self, slot: usize) -> Option<usize> {
        let held = self.slots[slot].as_ref()?;
        matches!(held.place, Place::File(file) if file == self.viewing).then(|| {
            self.scan()?
                .as_ref()
                .ok()?
                .find(held.sequence, held.time_us)
        })?
    }

    /// Takes the steps of every recording and revalidates both runs.
    fn scanned(&mut self, scanned: Scanned) {
        if let Some(level) = scanned.level
            && self.draft.fields[0].trim().is_empty()
        {
            self.draft.fields[0] = level;
        }
        self.applied = Some(self.draft.clone());
        self.marked = scanned.marked;
        self.problem = scanned.method.as_ref().err().cloned();
        self.method = scanned.method.ok();
        for (file, scan) in self.files.iter_mut().zip(scanned.scans) {
            file.scan = Some(scan.map(Arc::new));
        }
        self.settle();
    }

    /// What `Desk::rescan` does, without a worker.
    #[cfg(test)]
    pub(super) fn scan_now(&mut self) {
        for file in &mut self.files {
            file.scan = None;
        }
        if let (Some(roles), None) = (self.roles.clone(), self.unsupported) {
            let sources = self.files.iter().map(|f| f.source.clone()).collect();
            self.scanned(work(sources, roles, self.draft.clone()));
        }
    }

    /// What `Desk::open_experiment` does, without a worker.
    #[cfg(test)]
    pub(super) fn reopen(path: &Path) -> Result<Self, String> {
        let mut experiment = Self::opened(open(path)?);
        experiment.scan_now();
        Ok(experiment)
    }

    /// Resolves each slot against the current scans and redraws the overlay.
    fn settle(&mut self) {
        let files = &self.files;
        for slot in self.slots.iter_mut().flatten() {
            let Place::File(file) = slot.place else {
                slot.run = None;
                continue;
            };
            slot.run = files[file].scan.as_ref().map(|scan| {
                let scan = scan.as_ref().map_err(Clone::clone)?;
                scan.find(slot.sequence, slot.time_us)
                    .map(|step| scan.run(step))
                    .ok_or_else(|| "No step at this anchor with these settings".to_owned())
            });
        }
        self.overlay = View::new([self.run(0), self.run(1)]);
    }

    /// Uses a listed step as the baseline or the candidate, or releases it.
    /// The other run is left as it is.
    pub fn choose(&mut self, slot: usize, step: usize) {
        let Some(Ok(scan)) = self.scan() else { return };
        let picked = &scan.steps[step];
        let (sequence, time_us) = (picked.sequence, picked.time_us);
        self.slots[slot] = (self.chosen(slot) != Some(step)).then(|| Slot {
            place: Place::File(self.viewing),
            sequence,
            time_us,
            run: None,
            note: String::new(),
            set: None,
        });
        self.dirty = true;
        self.message = None;
        self.settle();
    }

    /// Adds a recording, or shows the one already loaded with the same bytes.
    /// With `locate`, it also stands in for that slot's missing recording.
    pub(super) fn adopt(
        &mut self,
        source: Arc<Source>,
        locate: Option<usize>,
        response: Option<usize>,
    ) {
        let index = self
            .files
            .iter()
            .position(|f| f.source.sha256 == source.sha256)
            .unwrap_or_else(|| {
                self.files.push(File {
                    source: source.clone(),
                    scan: None,
                });
                self.files.len() - 1
            });
        if let Some(Slot { place, .. }) = locate.and_then(|slot| self.slots[slot].as_mut())
            && let Place::Missing { saved, .. } = place
        {
            if saved.sha256 != source.sha256 {
                self.message = Some(format!(
                    "{} differs from the saved recording. Choose a step in it to replace the run.",
                    source.name
                ));
            } else if let Err(reason) = saved.verify(&source) {
                self.message = Some(reason);
            } else {
                *place = Place::File(index);
                self.dirty = true;
            }
        }
        self.viewing = index;
        if self.roles.is_none() {
            let measurable = |c: &usize| source.measurable(*c);
            let response = response
                .filter(measurable)
                .or_else(|| (0..source.channels.len()).find(measurable));
            if let Some(response) = response {
                self.set_response(response);
            } else {
                self.message = Some(format!(
                    "{} has no f32 or integer signal up to 32 bits",
                    source.name
                ));
            }
        }
    }

    /// Maps the response and guesses the rest from the fields beside it.
    pub fn set_response(&mut self, channel: usize) {
        let Some(file) = self.files.get(self.viewing) else {
            return;
        };
        let source = &file.source;
        let fields = source.trial_fields(channel);
        let command = fields
            .as_ref()
            .map(|f| f.command)
            .or_else(|| source.sibling(channel, "command"))
            .map(|c| source.key(c))
            .or_else(|| self.roles.as_ref().and_then(|r| r.command.clone()));
        self.draft.trial = fields.is_some() && (self.roles.is_none() || self.draft.trial);
        self.roles = Some(Roles {
            response: source.key(channel),
            command,
        });
        self.dirty = true;
    }

    pub fn set_command(&mut self, channel: usize) {
        if let (Some(file), Some(roles)) = (self.files.get(self.viewing), &mut self.roles) {
            roles.command = Some(file.source.key(channel));
            self.dirty = true;
        }
    }

    /// Associates a parameter set file with a run as a provided set. A file
    /// that cannot be read is refused and the run keeps what it had.
    pub(super) fn provide(&mut self, slot: usize, path: PathBuf) {
        let hint = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let set = set_file(path, hint, None);
        match (&set.document, &mut self.slots[slot]) {
            (Ok(_), Some(held)) => {
                held.set = Some(set);
                self.dirty = true;
                self.message = None;
            }
            (Err(reason), _) => self.message = Some(reason.clone()),
            (Ok(_), None) => {}
        }
    }

    /// Field changes from the baseline's set to the candidate's.
    pub fn set_changes(&self) -> Option<Vec<String>> {
        let document = |slot: usize| {
            self.slots[slot]
                .as_ref()?
                .set
                .as_ref()?
                .document
                .as_ref()
                .ok()
        };
        let (baseline, candidate) = (document(0)?, document(1)?);
        let other = Observations::offline(candidate.clone());
        let mut changes = Vec::new();
        for row in baseline.compare(Some(&other)) {
            let id = row.id;
            if row.bounds_changed {
                changes.push(format!("{id} limits changed"));
            }
            match row.decision {
                Decision::Missing => changes.push(format!("{id} only in the baseline set")),
                Decision::OnlyInComparison => {
                    changes.push(format!("{id} only in the candidate set"))
                }
                Decision::Incompatible => changes.push(format!("{id} type or fields changed")),
                Decision::UnitChanged => changes.push(format!("{id} unit changed")),
                Decision::Changed => {
                    let (Some(before), Some(after)) = (row.saved, row.other) else {
                        continue;
                    };
                    for field in before.fields() {
                        if let Some(f) = after.fields().iter().find(|f| f.name == field.name)
                            && !f.value.identical(&field.value)
                        {
                            let name = field
                                .name
                                .as_ref()
                                .map_or_else(|| id.to_owned(), |n| format!("{id}.{n}"));
                            changes.push(format!("{name}  {} → {}", field.value, f.value));
                        }
                    }
                }
                _ => {}
            }
        }
        Some(changes)
    }

    fn manifest(&self, path: &Path) -> Result<Manifest, String> {
        let method = self
            .method
            .as_ref()
            .filter(|_| self.applied.as_ref() == Some(&self.draft))
            .ok_or("Apply valid settings before saving.")?;
        let (method, edge) = Manifest::settings(self.name.clone(), method)?;
        let run = |slot: &Slot, label: &str| -> Result<RunFile, String> {
            let mut run = match &slot.place {
                Place::Missing { saved, .. } => (**saved).clone(),
                Place::File(file) => {
                    let file = &self.files[*file];
                    let (Some(Ok(scan)), Some(Ok(held))) = (&file.scan, &slot.run) else {
                        return Err(format!("The {label} is not a step with these settings."));
                    };
                    let mut run = RunFile::new(
                        scan,
                        manifest::hint(path, &file.source.path),
                        AnchorFile {
                            channel: scan.anchor_stream,
                            sequence: slot.sequence,
                            time_us: slot.time_us,
                        },
                    );
                    [run.build_id, run.boot_id] = held.identity.clone();
                    run
                }
            };
            run.note = Some(slot.note.trim().to_owned()).filter(|note| !note.is_empty());
            run.set = slot.set.as_ref().map(|set| SetRef {
                path: match &set.document {
                    Ok(_) => manifest::hint(path, &set.path),
                    Err(_) => set.hint.clone(),
                },
                sha256: set.sha256.clone(),
                provenance: "provided".into(),
            });
            Ok(run)
        };
        let baseline = self.slots[0]
            .as_ref()
            .ok_or("Choose a baseline before saving.")?;
        Ok(Manifest {
            format: manifest::FORMAT,
            measurement: super::MEASUREMENT,
            name: self.name.trim().to_owned(),
            method,
            edge,
            baseline: run(baseline, "baseline")?,
            candidate: self.slots[1]
                .as_ref()
                .map(|slot| run(slot, "candidate"))
                .transpose()?,
        })
    }

    /// Writes the manifest. An existing file is replaced only if it is the
    /// one this experiment last opened or wrote and it has not changed since.
    pub fn save(&mut self, path: PathBuf) -> bool {
        let result = manifest::named(path).and_then(|path| {
            if self.name.trim().is_empty() {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                self.name = file
                    .strip_suffix(&format!(".{}", manifest::EXTENSION))
                    .or_else(|| file.strip_suffix(".toml"))
                    .unwrap_or(&file)
                    .to_owned();
            }
            self.manifest(&path)?.save(&path, self.saved.as_ref())
        });
        match result {
            Ok(saved) => {
                let outside: Vec<_> = self
                    .slots
                    .iter()
                    .flatten()
                    .filter_map(|slot| match slot.place {
                        Place::File(file) => Some(&self.files[file].source),
                        Place::Missing { .. } => None,
                    })
                    .filter(|s| crate::workspace::relative_hint(&saved.path, &s.path).is_none())
                    .map(|s| s.name.clone())
                    .collect();
                self.message = Some(if outside.is_empty() {
                    format!("Saved {}", saved.path.display())
                } else {
                    format!(
                        "Saved. {} is outside the experiment's folder. Reopening asks to locate it.",
                        outside.join(", ")
                    )
                });
                self.saved = Some(saved);
                self.dirty = false;
                true
            }
            Err(error) => {
                self.message = Some(error);
                false
            }
        }
    }

    fn opened(opened: Opened) -> Self {
        let Opened {
            manifest,
            saved,
            sources,
            runs,
        } = opened;
        let method = manifest.method().expect("validated when parsed");
        let roles = manifest.baseline.roles().expect("validated when parsed");
        let saved_runs = std::iter::once(&manifest.baseline).chain(&manifest.candidate);
        let mut slots = saved_runs.zip(runs).map(|(run, (source, set))| {
            let source = source.and_then(|index| {
                if run.roles().as_ref() == Ok(&roles) {
                    Ok(index)
                } else {
                    Err("This run maps other signals than the baseline".to_owned())
                }
            });
            Slot {
                place: match source {
                    Ok(index) => Place::File(index),
                    Err(reason) => Place::Missing {
                        saved: Box::new(run.clone()),
                        reason,
                    },
                },
                sequence: run.anchor.sequence,
                time_us: run.anchor.time_us,
                run: None,
                note: run.note.clone().unwrap_or_default(),
                set,
            }
        });
        let slots = [slots.next(), slots.next()];
        let draft = Draft::of(&method);
        Self {
            show: true,
            name: manifest.name.clone(),
            applied: Some(draft.clone()),
            draft,
            method: Some(method),
            roles: Some(roles),
            slots,
            files: sources
                .into_iter()
                .map(|source| File { source, scan: None })
                .collect(),
            unsupported: (!manifest.measurable()).then_some(manifest.measurement),
            saved: Some(saved),
            ..Self::default()
        }
    }
}

impl Desk {
    /// Shows the comparison. From a replay tab it also offers that recording
    /// and, with `response`, maps the track the operator chose.
    pub fn compare_runs(&mut self, response: Option<usize>, cx: &mut Cx<'_, Self>) {
        self.experiment.show = true;
        self.experiment.message = None;
        let Some(file) = self.media.selected.map(|i| &self.media.files[i]) else {
            return;
        };
        let e = &mut self.experiment;
        let known = e
            .files
            .iter()
            .position(|f| Arc::ptr_eq(&f.source.recording, &file.recording));
        if let Some(index) = known {
            e.viewing = index;
            if let Some(response) = response.filter(|&c| e.files[index].source.measurable(c))
                && e.roles.as_ref().map(|r| &r.response)
                    != Some(&e.files[index].source.key(response))
            {
                e.set_response(response);
                self.rescan(cx);
            }
            return;
        }
        if e.busy() {
            return;
        }
        // Without a baseline there is nothing to keep, so start over here.
        if e.slots[0].is_none() {
            *e = Experiment {
                show: true,
                ..Experiment::default()
            };
        }
        e.adopt(Arc::new(Source::new(file)), None, response);
        self.rescan(cx);
    }

    /// Finds the steps of every recording again and revalidates both runs.
    pub fn rescan(&mut self, cx: &mut Cx<'_, Self>) {
        let e = &mut self.experiment;
        e.generation = Arc::new(());
        e.task = None;
        let (Some(roles), None) = (e.roles.clone(), e.unsupported) else {
            return;
        };
        if e.files.is_empty() {
            return;
        }
        for file in &mut e.files {
            file.scan = None;
        }
        let sources = e.files.iter().map(|f| f.source.clone()).collect();
        let draft = e.draft.clone();
        let generation = e.generation.clone();
        e.task = Some(cx.spawn_blocking(
            move || work(sources, roles, draft),
            move |app, result, cx| {
                cx.notify();
                let e = &mut app.experiment;
                if !Arc::ptr_eq(&generation, &e.generation) {
                    return;
                }
                e.task = None;
                match result {
                    Ok(scanned) => e.scanned(scanned),
                    Err(error) => e.problem = Some(error.to_string()),
                }
            },
        ));
    }

    /// Picks another completed recording. With `locate`, the file replaces
    /// that slot's missing recording if its bytes match the saved digest.
    pub fn add_recording(&mut self, locate: Option<usize>, cx: &mut Cx<'_, Self>) {
        let title = match locate.and_then(|slot| self.experiment.slots[slot].as_ref()) {
            Some(Slot {
                place: Place::Missing { saved, .. },
                ..
            }) => format!("Locate {}", saved.recording),
            _ => "Open a recording to compare".into(),
        };
        let dialog = FileDialog::new().title(title).filter("MCAP", ["mcap"]);
        let reply = move |app: &mut Desk,
                          result: Result<Option<PathBuf>, DialogError>,
                          cx: &mut Cx<'_, Self>| {
            let path = match result {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => {
                    app.experiment.message = Some(error.to_string());
                    return;
                }
            };
            app.experiment.message = None;
            app.experiment.loading = Some(cx.spawn_blocking(
                move || Source::open(&path),
                move |app, result, cx| {
                    cx.notify();
                    app.experiment.loading = None;
                    match result.map_err(|e| e.to_string()).and_then(|r| r) {
                        Ok(source) => {
                            app.experiment.adopt(Arc::new(source), locate, None);
                            app.rescan(cx);
                        }
                        Err(error) => app.experiment.message = Some(error),
                    }
                },
            ));
        };
        match shell::pick_file(cx, dialog, reply) {
            Ok(task) => task.detach(),
            Err(error) => self.experiment.message = Some(error.to_string()),
        }
    }

    /// Associates a parameter set file with a run as a provided set.
    pub fn attach_set(&mut self, slot: usize, cx: &mut Cx<'_, Self>) {
        let dialog = FileDialog::new()
            .title("Provide a parameter set for this run")
            .filter("Verlet parameters", ["toml"]);
        let reply = move |app: &mut Desk,
                          result: Result<Option<PathBuf>, DialogError>,
                          _: &mut Cx<'_, Self>| {
            match result {
                Ok(Some(path)) => app.experiment.provide(slot, path),
                Ok(None) => {}
                Err(error) => app.experiment.message = Some(error.to_string()),
            }
        };
        match shell::pick_file(cx, dialog, reply) {
            Ok(task) => task.detach(),
            Err(error) => self.experiment.message = Some(error.to_string()),
        }
    }

    pub fn pick_experiment(&mut self, cx: &mut Cx<'_, Self>) {
        let dialog = FileDialog::new()
            .title("Open experiment")
            .filter("Verlet experiment", ["toml"]);
        let reply = |app: &mut Desk,
                     result: Result<Option<PathBuf>, DialogError>,
                     cx: &mut Cx<'_, Self>| match result {
            Ok(Some(path)) => app.open_experiment(path, cx),
            Ok(None) => {}
            Err(error) => app.experiment.message = Some(error.to_string()),
        };
        match shell::pick_file(cx, dialog, reply) {
            Ok(task) => task.detach(),
            Err(error) => self.experiment.message = Some(error.to_string()),
        }
    }

    /// Reads a manifest and the recordings and sets it names.
    pub fn open_experiment(&mut self, path: PathBuf, cx: &mut Cx<'_, Self>) {
        self.experiment.show = true;
        self.experiment.message = None;
        self.experiment.loading = Some(cx.spawn_blocking(
            move || open(&path),
            |app, result, cx| {
                cx.notify();
                app.experiment.loading = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(opened) => {
                        app.prefs
                            .record(&opened.saved.path, crate::preferences::Kind::Experiment);
                        app.prefs.skip();
                        app.experiment = Experiment::opened(opened);
                        app.rescan(cx);
                    }
                    Err(error) => app.experiment.message = Some(error),
                }
            },
        ));
    }

    fn write_experiment(&mut self, path: PathBuf) {
        if self.experiment.save(path)
            && let Some(saved) = &self.experiment.saved
        {
            self.prefs
                .record(&saved.path, crate::preferences::Kind::Experiment);
        }
    }

    /// Saves to the open manifest, or asks for a new path.
    pub fn save_experiment(&mut self, new: bool, cx: &mut Cx<'_, Self>) {
        let e = &mut self.experiment;
        if let (false, Some(saved)) = (new, &e.saved) {
            let path = saved.path.clone();
            self.write_experiment(path);
            return;
        }
        let stem = match e.name.trim() {
            "" => "step-response",
            name => name,
        };
        let dialog = FileDialog::new()
            .title("Save experiment as")
            .filter("Verlet experiment", ["toml"])
            .file_name(format!("{stem}.{}", manifest::EXTENSION));
        let reply = |app: &mut Desk,
                     result: Result<Option<PathBuf>, DialogError>,
                     _: &mut Cx<'_, Self>| match result {
            Ok(Some(path)) => app.write_experiment(path),
            Ok(None) => {}
            Err(error) => app.experiment.message = Some(error.to_string()),
        };
        match shell::save_file(cx, dialog, reply) {
            Ok(task) => task.detach(),
            Err(error) => e.message = Some(error.to_string()),
        }
    }
}
