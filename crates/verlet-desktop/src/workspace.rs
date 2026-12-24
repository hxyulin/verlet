//! Portable dashboard data and the tab-local mapping to runtime catalogs.
mod actions;
mod autosave;
pub(crate) use autosave::Layout;
pub mod bench;
pub use format::Step;
mod binding;
mod connect;
mod format;
#[cfg(test)]
mod hardware_tests;
mod rows;
mod storage;
pub(crate) use storage::{read as read_toml, relative_hint, replace, resolve, save_copy};
#[cfg(test)]
mod tests;
use crate::{
    Desk, MAX_ROWS, Tab, WatchOptions, Workspace,
    charts::{Chart, ChartId, Charts, Definition, Input, Inputs, Plan, Side, SignalId, Trace},
    media::Playback,
};
pub use actions::{Manager, Page};
pub use binding::{Destination, Preview};
use format::{Axis, File, Origin, Panel, Placement, Request, TimeGroup};
use indexmap::IndexMap;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use verlet_core::ClockSource;
use verlet_desktop::derived::Run;

#[derive(Clone)]
pub struct Loaded {
    pub path: PathBuf,
    text: String,
    pub file: File,
}

#[derive(Default)]
pub struct Document {
    pub dock: crate::docking::Panels,
    pub view_id: verlet_desktop::snapshot::ViewId,
    // Identity for asynchronous dialogs, independent of the shared session ID.
    pub token: Arc<()>,
    pub loaded: Option<Loaded>,
    // An unsaved live tab can acquire missing inputs on reconnect. Keep their
    // requests for Save As without inventing a destination on disk.
    draft: Option<Box<Loaded>>,
    names: HashMap<SignalId, String>,
    panels: HashMap<ChartId, String>,
    pub missing: HashMap<SignalId, (String, String)>,
    pub default_span: Option<u64>,
}

impl Document {
    fn original(&self) -> Option<&Loaded> {
        self.loaded.as_ref().or(self.draft.as_deref())
    }

    pub fn name(&self) -> Option<&str> {
        self.loaded.as_ref().map(|l| l.file.name.as_str())
    }
}

#[derive(Clone, Copy)]
pub enum Active<'a> {
    Live(&'a Workspace),
    Replay(&'a Playback),
}

impl<'a> Active<'a> {
    pub fn charts(self) -> &'a Charts {
        match self {
            Self::Live(w) => &w.charts,
            Self::Replay(p) => &p.charts,
        }
    }
    pub fn span(self) -> u64 {
        match self {
            Self::Live(w) => w.span,
            Self::Replay(p) => p.span,
        }
    }

    // Allocate readable keys before the first save. A committed expression
    // retains its input keys even if the watch list later changes order.
    pub fn inputs(self) -> Inputs {
        let charts = self.charts();
        let doc = &charts.document;
        let mut inputs = Inputs::new();
        let run = match self {
            Self::Live(w) => w.id.run(),
            Self::Replay(p) => p.run,
        };
        let mut names = doc.names.clone();
        names.retain(|_, name| !charts.definitions().any(|d| &d.key == name));
        names.extend(charts.dependencies().map(|(id, key)| (id, key.to_owned())));
        let mut reserved: std::collections::HashSet<_> = names
            .values()
            .cloned()
            .chain(charts.definitions().map(|d| d.key.clone()))
            .collect();
        let mut add = |raw: usize, path: &str, descriptor: &verlet_core::Descriptor, clock| {
            let id = SignalId::Raw(raw);
            let key = names.get(&id).cloned().unwrap_or_else(|| {
                let leaf = path.rsplit('.').next().unwrap_or(path);
                let mut base: String = leaf
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                if !base.starts_with(|c: char| c.is_ascii_alphabetic()) {
                    base.insert_str(0, "signal_");
                }
                let mut key = base.clone();
                let mut n = 1;
                while !reserved.insert(key.clone()) {
                    n += 1;
                    key = format!("{base}_{n}");
                }
                key
            });
            inputs.insert(
                key,
                Input {
                    run,
                    id,
                    descriptor: descriptor.clone(),
                    clock,
                },
            );
        };
        match self {
            Self::Live(w) => {
                for row in &w.rows {
                    let node = &w.nodes[row.node];
                    add(
                        row.node,
                        &node.path,
                        &node.signal.as_ref().unwrap().descriptor,
                        row.clock,
                    );
                }
            }
            Self::Replay(p) => {
                for (i, track) in p.tracks.iter().enumerate() {
                    add(i, &track.name, &track.descriptor, p.source(i).clock);
                }
            }
        }
        if let Some(loaded) = doc.original() {
            for (&id, (key, _)) in &doc.missing {
                let s = &loaded.file.signals[key];
                inputs.insert(
                    key.clone(),
                    Input {
                        run,
                        id,
                        descriptor: s.descriptor().expect("validated request"),
                        clock: s.domain().expect("validated clock"),
                    },
                );
            }
        }
        inputs
    }

    fn snapshot(self, path: &Path) -> Result<Snapshot, String> {
        let charts = self.charts();
        let doc = &charts.document;
        let original = doc.original().map(|l| &l.file);
        let source = original
            .map_or("main", |f| f.sources.get_index(0).unwrap().0)
            .to_owned();
        let group = original
            .map_or("time", |f| f.time_groups.get_index(0).unwrap().0)
            .to_owned();
        let mut origin = Origin {
            hardware: doc.original().and_then(|l| l.hardware_for(path)),
            ..Origin::default()
        };
        let mut requests = IndexMap::new();
        match self {
            Self::Live(w) => {
                origin.target = Some(w.session.target().id.to_string());
                if let Some(board) = &w.board {
                    origin.hardware =
                        Some(bench::Hardware::for_board(board, origin.hardware.take()));
                }
                for row in &w.rows {
                    let signal = w.nodes[row.node].signal.as_ref().unwrap();
                    let mut request = Request::new(
                        &signal.id,
                        &signal.descriptor,
                        signal.selection.iter().cloned(),
                        row.clock,
                        &row.options,
                    );
                    if let (Some(board), Some(hw)) = (&w.board, &mut origin.hardware) {
                        let declaration = board
                            .origins
                            .get(&signal.id)
                            .ok_or("Missing physical declaration")?;
                        request.memory = Some(hw.capture(declaration, path));
                    }
                    requests.insert(SignalId::Raw(row.node), request);
                }
            }
            Self::Replay(p) => {
                origin.target = p.recording.streams().first().map(|s| s.target.to_string());
                origin.start_ns = Some(p.recording.start_ns());
                origin.recording = storage::relative_hint(path, &p.path);
                for (i, track) in p.tracks.iter().enumerate() {
                    let id = SignalId::Raw(i);
                    let plotted = charts
                        .list()
                        .iter()
                        .any(|c| c.traces.iter().any(|t| t.signal == id));
                    // A live dashboard can include watch-table rows without
                    // placements. Keep those requests through a replay edit.
                    let prior = doc.names.get(&id).and_then(|n| original?.signals.get(n));
                    let watch_only = doc.names.get(&id).is_some_and(|name| {
                        original.is_some_and(|file| {
                            file.signals.contains_key(name)
                                && !file
                                    .charts
                                    .iter()
                                    .flat_map(|c| &c.traces)
                                    .any(|t| &t.signal == name)
                        })
                    });
                    if plotted || watch_only || charts.dependencies().any(|(raw, _)| raw == id) {
                        let mut request = p.request(track);
                        if let Some(prior) = prior.filter(|r| r.memory.is_some()) {
                            request = prior.clone();
                        }
                        if let Some(prior) = prior
                            && prior.binding.is_none()
                        {
                            request.binding = None;
                        }
                        requests.insert(id, request);
                    }
                }
            }
        }
        if let Some(f) = original {
            for (&id, (key, _)) in &doc.missing {
                if let Some(spec) = f.signals.get(key) {
                    requests.insert(id, spec.clone());
                }
            }
        }
        let mut names: HashMap<_, _> = self
            .inputs()
            .into_iter()
            .filter(|(_, input)| requests.contains_key(&input.id))
            .map(|(key, input)| (input.id, key))
            .collect();
        let mut derived = IndexMap::new();
        for d in charts.definitions() {
            names.insert(d.id, d.key.clone());
            derived.insert(d.key.clone(), format::Formula::from(d));
        }
        let mut panels = doc.panels.clone();
        let mut signals = IndexMap::new();
        for (id, mut request) in requests {
            request.source = source.clone();
            let key = names.get(&id).ok_or("Missing input key")?;
            signals.insert(key.clone(), request);
        }
        let mut list = vec![];
        for c in charts.list() {
            let axis = |t: &Trace| Axis {
                unit: t.unit.as_ref().map(ToString::to_string),
                range: "auto".into(),
            };
            let mut traces = vec![];
            let mut measurements = vec![];
            for t in &c.traces {
                let signal = names.get(&t.signal).ok_or("Missing chart signal")?.clone();
                if !t.pins.is_empty() {
                    measurements.push(format::Pins {
                        signal: signal.clone(),
                        metrics: t.pins.clone(),
                    });
                }
                traces.push(Placement {
                    signal,
                    label: t.label.clone(),
                    axis: t.side,
                    color: t.color.to_string(),
                    visible: !t.hidden,
                });
            }
            list.push(Panel {
                id: stable_key(&mut panels, c.id, "chart"),
                title: c.title.clone(),
                time_group: group.clone(),
                height: c.height,
                left: axis(c.axis(Side::Left).ok_or("Missing left axis")?),
                right: c.axis(Side::Right).map(axis),
                traces,
                measurements,
            });
        }
        let name = original.map(|f| f.name.clone()).unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .trim_end_matches(".verlet")
                .to_owned()
        });
        let initial = match self {
            Self::Live(_) => 5_000_000,
            Self::Replay(p) => p.recording.duration_us().clamp(100_000, 5_000_000),
        };
        let span_us = doc
            .default_span
            .unwrap_or_else(|| original.map_or(initial, |f| f.time_groups[0].span_us));
        if let Some(hw) = &mut origin.hardware {
            hw.images.retain(|key, _| {
                signals.values().any(
                    |s| matches!(&s.memory,Some(crate::hardware::Memory::Elf(e)) if &e.image==key),
                )
            });
        }
        let mut extensions = original.map(|f| f.extensions.clone()).unwrap_or_default();
        doc.dock.save(&mut extensions)?;
        let ids: Vec<_> = list.iter().map(|p| p.id.as_str()).collect();
        rows::save(&ids, charts.list(), &mut extensions)?;
        let file = File {
            version: if origin.hardware.is_some() {
                4
            } else if derived.is_empty() {
                1
            } else if derived.values().any(|d| d.driver.is_some()) {
                3
            } else {
                2
            },
            derived,
            name,
            sources: IndexMap::from([(source, origin)]),
            signals,
            time_groups: IndexMap::from([(group, TimeGroup { span_us })]),
            charts: list,
            extensions,
        };
        file.validate()?;
        names.retain(|id, _| !matches!(id, SignalId::Derived(_)));
        Ok(Snapshot {
            file,
            names,
            panels,
        })
    }
}

impl Desk {
    /// Rebind the current in-memory layout, including unsaved edits. The new
    /// run must not inherit buffers, write permits, or formula state.
    pub(crate) fn resume_tab(
        &self,
        prior: &Workspace,
        session: crate::Session,
        board: Arc<crate::hardware::Board>,
    ) -> Result<Tab, String> {
        let mut work = Workspace::empty(session)?;
        work.board = Some(board.clone());
        let doc = &prior.charts.document;
        let path = doc
            .loaded
            .as_ref()
            .map_or_else(|| PathBuf::from("Live.verlet.toml"), |l| l.path.clone());
        let file = Active::Live(prior).snapshot(&path)?.file;
        let loaded = Loaded {
            path,
            file,
            text: doc
                .loaded
                .as_ref()
                .map(|l| l.text.clone())
                .unwrap_or_default(),
        };
        let old = prior.board.as_ref().ok_or("No prior declarations")?;
        let skipped = loaded
            .file
            .signals
            .values()
            .map(|s| {
                let compatible = s
                    .capability
                    .parse::<verlet_core::CapabilityId>()
                    .ok()
                    .and_then(|id| old.origins.get(&id).zip(board.origins.get(&id)))
                    .is_some_and(|(a, b)| a.compatible_with(b));
                (!compatible).then(|| "Review this field in the new firmware".to_owned())
            })
            .collect::<Vec<_>>();
        let mut preview = Preview::matching(loaded, Destination::Live(work), &skipped)?;
        preview.restore(&self.pump, MAX_ROWS.saturating_sub(self.count()))?;
        let Destination::Live(mut work) = preview.target else {
            unreachable!()
        };
        if doc.loaded.is_none() {
            let doc = &mut work.charts.document;
            doc.draft = doc
                .loaded
                .take()
                .filter(|_| !doc.missing.is_empty())
                .map(Box::new);
        }
        work.span = prior.span;
        Ok(Tab::from_workspace(work))
    }
}

fn stable_key<K: Copy + Eq + std::hash::Hash>(
    keys: &mut HashMap<K, String>,
    id: K,
    prefix: &str,
) -> String {
    if let Some(key) = keys.get(&id) {
        return key.clone();
    }
    let mut n = keys.len() + 1;
    while keys.values().any(|k| *k == format!("{prefix}_{n}")) {
        n += 1;
    }
    let key = format!("{prefix}_{n}");
    keys.insert(id, key.clone());
    key
}

/// What Save as leaves in the tab.
#[cfg(test)]
pub(crate) fn saved(work: &Workspace, path: &Path) -> Loaded {
    let snapshot = Active::Live(work).snapshot(path).unwrap();
    snapshot.save(path.to_owned(), None).unwrap().1
}

struct Snapshot {
    file: File,
    names: HashMap<SignalId, String>,
    panels: HashMap<ChartId, String>,
}

impl Playback {
    fn request(&self, t: &crate::media::Track) -> Request {
        let s = &self.recording.streams()[t.stream];
        Request::new(
            &s.id,
            &t.descriptor,
            s.selection.iter().chain(&t.selection).cloned(),
            s.clock,
            &WatchOptions::new(s.rate_hz).binding(s.binding.clone()),
        )
    }
}

impl Desk {
    pub fn board(&self) -> Option<Active<'_>> {
        if self.dashboard.offline.is_some() {
            return None;
        }
        if let Some(i) = self.media.selected {
            Some(Active::Replay(&self.media.files[i]))
        } else {
            self.tabs.get(self.current).map(|t| Active::Live(&t.work))
        }
    }
    pub fn document_mut(&mut self) -> Option<&mut Document> {
        if self.dashboard.offline.is_some() {
            return None;
        }
        if let Some(i) = self.media.selected {
            Some(&mut self.media.files[i].charts.document)
        } else {
            self.tabs
                .get_mut(self.current)
                .map(|t| &mut t.work.charts.document)
        }
    }
}
