//! Apply local commands on the UI thread using the same models as native controls.

use crate::{
    Desk, MAX_ROWS,
    charts::{ChartId, Definition, Edit, Inputs, Page, Plan, Sampling, SignalId, Source},
    workspace::Active,
};
use std::{
    collections::{BTreeMap, HashMap},
    time::Instant,
};
use verlet_core::{WatchOptions, tree::NodeRef};
use verlet_desktop::derived::Alignment;
use verlet_inspect::{
    Applied, ChartEdit, Code, Command, Destination, Error, ShareId, Signal, Signals, Step,
    snapshot::{Time, ViewId},
};

fn invalid(message: impl AsRef<str>) -> Error {
    Error::new(Code::InvalidRequest, message.as_ref())
}

fn chart_missing() -> Error {
    Error::new(Code::ChartUnavailable, "Unknown chart in this tab")
}

fn lookup(active: Active<'_>, inputs: &Inputs, key: &str) -> Option<SignalId> {
    inputs.get(key).map(|i| i.id).or_else(|| {
        active
            .charts()
            .definitions()
            .find(|d| d.key == key)
            .map(|d| d.id)
    })
}

fn resolve(active: Active<'_>, inputs: &Inputs, key: &str) -> Result<SignalId, Error> {
    lookup(active, inputs, key)
        .filter(|&id| active.charts().missing(id).is_none())
        .ok_or_else(|| Error::new(Code::TraceUnavailable, "Unknown or unavailable signal key"))
}

fn plot_source(active: Active<'_>, inputs: &Inputs, key: &str) -> Result<Source, Error> {
    let charts = active.charts();
    let id = resolve(active, inputs, key)?;
    let raw = charts.driver(id).ok_or_else(|| invalid("Missing driver"))?;
    let input = inputs
        .values()
        .find(|i| i.id == SignalId::Raw(raw))
        .ok_or_else(|| invalid("Missing input"))?;
    Ok(charts.source_for(
        id,
        Source {
            id: input.id,
            clock: input.clock,
            unit: input.descriptor.unit.clone(),
        },
    ))
}

fn formula_plan(
    active: Active<'_>,
    inputs: &Inputs,
    key: &str,
    expression: &str,
    driver: Option<&String>,
    previous: &BTreeMap<String, Time>,
) -> Result<Plan, Error> {
    let charts = active.charts();
    let timelines = charts.timelines(inputs, expression).map_err(invalid)?;
    let sampling = if let Some(driver) = driver {
        if !timelines.contains(driver)
            || previous
                .keys()
                .any(|k| k == driver || !timelines.contains(k))
        {
            return Err(invalid(
                "Choose a referenced driver and align only secondary inputs",
            ));
        }
        let align = timelines
            .into_iter()
            .filter(|k| k != driver)
            .map(|k| {
                let mode = previous
                    .get(&k)
                    .map_or(Alignment::Exact, |age| Alignment::Previous {
                        max_age_us: age.0,
                    });
                (k, mode)
            })
            .collect();
        Some(Sampling {
            driver: driver.to_owned(),
            align,
        })
    } else {
        if !previous.is_empty() || timelines.len() > 1 {
            return Err(invalid("Specify the driver for a multi-input formula"));
        }
        None
    };
    let draft = Definition {
        id: charts.next_formula(),
        key: key.to_owned(),
        expression: expression.to_owned(),
        sampling,
    };
    charts.propose(inputs, draft).map_err(invalid)
}

/// Resolve the key against this view, then use the same edits and undo stack as the UI.
fn chart_edit(active: Active<'_>, id: ChartId, change: &ChartEdit) -> Result<Option<Edit>, Error> {
    use ChartEdit as C;
    let chart = active
        .charts()
        .list()
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(chart_missing)?;
    let trace = |key: &str| {
        // Missing inputs still have a layout. The user may rename or remove them.
        lookup(active, &active.inputs(), key)
            .filter(|&signal| chart.traces.iter().any(|t| t.signal == signal))
            .ok_or_else(|| Error::new(Code::TraceUnavailable, "Trace is not on this chart"))
    };
    Ok(Some(match change {
        C::Rename { label, key } => {
            if label.chars().count() > 80 || label.chars().any(char::is_control) {
                return Err(invalid("Use at most 80 characters on one line"));
            }
            Edit::Rename(id, key.as_deref().map(trace).transpose()?, label.clone())
        }
        C::Color { key, color } => Edit::Color(id, trace(key)?, color.parse().map_err(invalid)?),
        C::Show { key } | C::Hide { key } => {
            Edit::Visibility(id, trace(key)?, matches!(change, C::Show { .. }))
        }
        C::Solo { key } => {
            let desired = key.as_deref().map(trace).transpose()?;
            match (desired, chart.solo) {
                (Some(signal), current) if current != desired => Edit::Solo(id, signal),
                (None, Some(signal)) => Edit::Solo(id, signal),
                _ => return Ok(None),
            }
        }
        C::Copy { key, target } | C::Move { key, target } => {
            let signal = trace(key)?;
            let target = target.map(ChartId);
            if matches!(change, C::Move { .. }) {
                Edit::Move(id, signal, target)
            } else {
                Edit::Copy(id, signal, target)
            }
        }
        C::Remove { key } => Edit::Remove(id, trace(key)?),
        C::Duplicate {} => Edit::Duplicate(id),
        C::Up {} => Edit::Reorder(id, -1),
        C::Down {} => Edit::Reorder(id, 1),
        C::Resize { height } if (1..=4).contains(height) => Edit::Resize(id, *height),
        C::Resize { .. } => return Err(invalid("Use a height from 1 to 4")),
        C::Close {} => Edit::Close(id),
    }))
}

impl Desk {
    pub(crate) fn signal_page(
        &self,
        id: ViewId,
        share_id: ShareId,
        search: Option<String>,
        offset: usize,
    ) -> Result<Signals, Error> {
        let active = self
            .tabs
            .iter()
            .find(|t| t.work.charts.document.view_id == id)
            .map(|t| Active::Live(&t.work))
            .or_else(|| {
                self.media
                    .files
                    .iter()
                    .find(|p| p.charts.document.view_id == id)
                    .map(Active::Replay)
            })
            .ok_or_else(|| invalid("Offline workspaces do not have a signal catalog"))?;
        let keys: HashMap<_, _> = active
            .inputs()
            .into_iter()
            .map(|(key, input)| (input.id, key))
            .collect();
        let search = search.unwrap_or_default().to_lowercase();
        let matches = |path: &str| search.is_empty() || path.to_lowercase().contains(&search);
        let signal =
            |slot: Option<usize>, path: &str, d: &verlet_core::Descriptor, bindings| Signal {
                path: path.into(),
                capability: None,
                select: vec![],
                key: slot.and_then(|i| keys.get(&SignalId::Raw(i)).cloned()),
                ty: d.ty.to_string(),
                unit: d.unit.as_ref().map(ToString::to_string),
                bindings,
            };
        const PAGE: usize = 32;
        let mut signals: Vec<_> = match active {
            Active::Live(w) => w
                .subscriptions(&search, offset, PAGE + 1, None, |_| true)
                .into_iter()
                .filter_map(|at| {
                    let path = w.tree_index().path(&at)?;
                    let (descriptor, bindings) = w.subscription(&at)?;
                    let mut signal = signal(w.signal_slot(&at), &path, descriptor, bindings);
                    if let NodeRef::Value { capability, select } = &at {
                        signal.capability = Some(capability.to_string());
                        signal.select = select.iter().map(Into::into).collect();
                    }
                    Some(signal)
                })
                .collect(),
            Active::Replay(p) => p
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches(&t.name))
                .skip(offset)
                .take(PAGE + 1)
                .map(|(i, t)| signal(Some(i), &t.name, &t.descriptor, vec![]))
                .collect(),
        };
        let next_offset = offset.checked_add(PAGE).filter(|_| signals.len() > PAGE);
        signals.truncate(PAGE);
        Ok(Signals {
            share_id,
            signals,
            next_offset,
        })
    }

    pub(crate) fn control_dialog_open(&self) -> bool {
        self.review.is_some()
            || self.media.save_dialog.is_some()
            || self.dashboard.open
            || self
                .tabs
                .get(self.current)
                .is_some_and(|t| t.parameters.sets.modal())
            || self.experiment.show
            || self.offline_sets.show
            || self.opening.is_some()
            || self.setup.is_some()
            || self.watch_warning.is_some()
            || self.formula.is_some()
            || self.analysis.is_some()
            || self.guiding()
            || self
                .tabs
                .get(self.current)
                .is_some_and(|t| t.work.lesson.is_some())
    }

    pub(crate) fn control(
        &mut self,
        id: ViewId,
        share_id: ShareId,
        command: Command,
    ) -> Result<Applied, Error> {
        if self.control_dialog_open()
            || self.intro.is_some()
            || self.board().is_some_and(|a| a.charts().menu.is_some())
        {
            return Err(Error::new(
                Code::Busy,
                "Finish the open desktop dialog first",
            ));
        }
        let mut result = Applied {
            awaiting_confirmation: matches!(command, Command::Prepare { .. }),
            share_id,
            command,
            chart_id: None,
            key: None,
            cursors_us: None,
        };
        if matches!(result.command, Command::Select {}) {
            self.select_view(id)?;
            return Ok(result);
        }
        if self.selected_view_id() != Some(id) {
            return Err(invalid("Select this tab before changing it"));
        }
        let active = self
            .board()
            .ok_or_else(|| invalid("Select a live or replay tab"))?;
        let charts = active.charts();
        match &result.command {
            Command::Select {} => unreachable!(),
            Command::Prepare { proposal } => {
                self.review = Some(self.review_proposal(id, proposal)?);
            }
            Command::Show { destination } => {
                use crate::docking::Panel;
                let panel = match destination {
                    Destination::Browser => Panel::Browser,
                    Destination::Watches if matches!(active, Active::Replay(_)) => {
                        return Err(invalid("Replay has no watch panel"));
                    }
                    Destination::Watches => Panel::Watches,
                    Destination::Model if !cfg!(feature = "experimental-model") => {
                        return Err(invalid(
                            "The Model page requires the experimental-model feature",
                        ));
                    }
                    Destination::Charts | Destination::States | Destination::Model => {
                        self.turn_page(match destination {
                            Destination::States => Page::States,
                            Destination::Model => Page::Model,
                            _ => Page::Charts,
                        });
                        Panel::Analysis
                    }
                };
                self.charts().document.dock.show(panel);
            }
            Command::Seek { position_us } => {
                let Active::Replay(p) = active else {
                    return Err(invalid("Only replay tabs can seek"));
                };
                if position_us.0 > p.recording.duration_us() {
                    return Err(invalid("Position exceeds recording duration"));
                }
                self.playback().seek(position_us.0);
            }
            Command::Undo {} => {
                if !charts.can_undo() {
                    return Err(invalid("No chart edit to undo"));
                }
                self.charts().undo();
                self.show_chart_page();
            }
            Command::Edit { chart_id, edit } => {
                if let Some(change) = chart_edit(active, ChartId(*chart_id), edit)? {
                    self.charts().edit(change).map_err(invalid)?;
                }
                result.chart_id = match edit {
                    ChartEdit::Duplicate {}
                    | ChartEdit::Move { target: None, .. }
                    | ChartEdit::Copy { target: None, .. } => {
                        self.charts().list().last().map(|chart| chart.id.0)
                    }
                    ChartEdit::Move { target, .. } | ChartEdit::Copy { target, .. } => *target,
                    ChartEdit::Close {} => None,
                    _ => self
                        .charts()
                        .list()
                        .iter()
                        .any(|c| c.id.0 == *chart_id)
                        .then_some(*chart_id),
                };
                self.show_chart_page();
            }
            Command::Freeze {} | Command::Resume {} => {
                let freeze = matches!(result.command, Command::Freeze {});
                if self.media.selected.is_some() {
                    let now = Instant::now();
                    let playback = self.playback();
                    if playback.playing(now) == freeze {
                        playback.toggle(now);
                    }
                } else if freeze {
                    self.active().work.freeze();
                } else {
                    self.active().work.follow();
                }
            }
            Command::Focus { chart_id } => {
                let desired = chart_id.map(ChartId);
                let current = charts.maximized();
                if desired.is_some_and(|id| !charts.list().iter().any(|c| c.id == id)) {
                    return Err(chart_missing());
                }
                if desired != current
                    && let Some(target) = desired.or(current)
                {
                    self.charts()
                        .edit(Edit::Maximize(target))
                        .map_err(invalid)?;
                }
                result.chart_id = *chart_id;
                self.show_chart_page();
            }
            Command::Cursors {
                chart_id,
                key,
                a_us,
                b_us,
            } => {
                let signal = resolve(active, &active.inputs(), key)?;
                let chart = charts
                    .list()
                    .iter()
                    .find(|c| c.id.0 == *chart_id)
                    .ok_or_else(chart_missing)?;
                let board = self.chart_board();
                let view = board.chart_view(chart, board.viewport(chart.clock));
                if !charts
                    .document
                    .dock
                    .visible(crate::docking::Panel::Analysis)
                    || charts.page != Page::Charts
                    || !view.window.contains(a_us.0)
                    || !view.window.contains(b_us.0)
                {
                    return Err(invalid(
                        "Choose cursor times inside the displayed chart window",
                    ));
                }
                let mut selection = board
                    .start(Some((chart.id, signal)), Some(a_us.0))
                    .ok_or_else(|| {
                        Error::new(
                            Code::TraceUnavailable,
                            "Choose a visible trace with finite samples",
                        )
                    })?;
                selection.drag_to(b_us.0);
                selection.release();
                result.cursors_us = Some(selection.at.map(Time));
                result.chart_id = Some(*chart_id);
                result.key = Some(key.clone());
                self.install_selection(selection, board.replay_position());
            }
            Command::Watch {
                path,
                capability,
                select,
                rate_hz,
                binding,
            } => {
                if !matches!(active, Active::Live(_)) {
                    return Err(invalid("Only live tabs can add a watch"));
                }
                let at = self.watch_target(path.as_deref(), capability.as_deref(), select)?;
                result.key = self.add_catalog_watch(&at, *rate_hz, binding.as_deref())?;
                result.chart_id = self.charts().list().last().map(|c| c.id.0);
                self.show_chart_page();
            }
            Command::Plot { key, chart_id } | Command::Formula { key, chart_id, .. } => {
                if chart_id.is_some_and(|id| !charts.list().iter().any(|c| c.id.0 == id)) {
                    return Err(chart_missing());
                }
                let inputs = active.inputs();
                let target = chart_id.map(ChartId);
                if let Command::Formula {
                    expression,
                    driver,
                    previous,
                    ..
                } = &result.command
                {
                    let plan =
                        formula_plan(active, &inputs, key, expression, driver.as_ref(), previous)?;
                    self.charts()
                        .apply_formula(plan, key, target)
                        .map_err(invalid)?;
                } else {
                    let source = plot_source(active, &inputs, key)?;
                    self.charts()
                        .edit(Edit::Place(source, target))
                        .map_err(invalid)?;
                }
                result.key = Some(key.clone());
                result.chart_id = chart_id.or_else(|| self.charts().list().last().map(|c| c.id.0));
                self.show_chart_page();
            }
        }
        Ok(result)
    }

    /// The one signal in the selected tab that a watch request names. A path
    /// is only a label, so it has to be unique.
    fn watch_target(
        &self,
        path: Option<&str>,
        capability: Option<&str>,
        select: &[Step],
    ) -> Result<NodeRef, Error> {
        let work = &self.tabs[self.current].work;
        let unknown = || invalid("Choose a subscribable signal from signals");
        match (path, capability) {
            (Some(path), None) if select.is_empty() => {
                let mut matches = work.signals_at(path).into_iter().filter(|at| {
                    work.tree_index().path(at).as_deref() == Some(path)
                        && work.subscription(at).is_some()
                });
                let at = matches.next().ok_or_else(unknown)?;
                if matches.next().is_some() {
                    return Err(invalid(
                        "Several signals display this path. Use the capability and select from signals.",
                    ));
                }
                Ok(at)
            }
            (None, Some(id)) => {
                let at = NodeRef::Value {
                    capability: id.parse().map_err(|_| unknown())?,
                    select: select.iter().map(Into::into).collect(),
                };
                work.subscription(&at).ok_or_else(unknown)?;
                Ok(at)
            }
            _ => Err(invalid(
                "Name the signal by path, or by capability with select",
            )),
        }
    }

    fn add_catalog_watch(
        &mut self,
        at: &NodeRef,
        rate_hz: u32,
        binding: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let tab = &self.tabs[self.current];
        if !tab.connected || self.count() >= MAX_ROWS {
            return Err(invalid("Reconnect the tab or free a watch row"));
        }
        let slot = tab.work.signal_slot(at);
        if slot.is_some_and(|slot| tab.work.row(slot).is_some()) {
            return Err(invalid("Already watched. Plot it by key."));
        }
        let mut options = WatchOptions::new(rate_hz);
        if let Some(binding) = binding {
            options = options.binding(binding.parse().map_err(|_| invalid("Invalid binding ID"))?);
        }
        let work = &mut self.tabs[self.current].work;
        let index = work
            .ensure_signal(at)
            .ok_or_else(|| invalid("Signal unavailable"))?;
        work.watch(index, options, true, &self.pump)
            .map_err(invalid)?;
        let key = Active::Live(work)
            .inputs()
            .into_iter()
            .find(|(_, i)| i.id == SignalId::Raw(index))
            .map(|(k, _)| k);

        Ok(key)
    }

    pub(in crate::view) fn show_chart_page(&mut self) {
        self.charts()
            .document
            .dock
            .show(crate::docking::Panel::Analysis);
        if self.charts().page != Page::Charts {
            self.turn_page(Page::Charts);
        }
        if self.media.selected.is_some() {
            self.playback().release_hidden();
        }
    }

    fn select_view(&mut self, id: ViewId) -> Result<(), Error> {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.work.charts.document.view_id == id)
        {
            self.dashboard.offline = None;
            self.media.selected = None;
            self.current = i;
            self.refresh();
        } else if let Some(i) = self
            .media
            .files
            .iter()
            .position(|p| p.charts.document.view_id == id)
        {
            self.dashboard.offline = None;
            self.media.selected = Some(i);
        } else if let Some(i) = self.dashboard.benches.iter().position(|b| b.view_id == id) {
            self.media.selected = None;
            self.dashboard.offline = Some(i);
        } else {
            return Err(Error::new(Code::ShareUnavailable, "Tab closed"));
        }
        self.home = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        media::Playback,
        tests::{demo_desk, sample_file},
    };

    fn signals_desk(board: verlet_core::MockTarget) -> (Desk, ViewId, ShareId) {
        use crate::reader::Pump;
        use std::sync::Arc;
        let runtime = Arc::new(verlet_core::Runtime::new());
        let id = runtime.attach_mock(board).unwrap();
        let session = runtime.client().open(id).unwrap();
        let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session.into()).unwrap();
        let view = desk.selected_view_id().unwrap();
        (
            desk,
            view,
            "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap(),
        )
    }

    #[test]
    fn two_declared_ids_with_one_path_cannot_start_an_ambiguous_watch() {
        use verlet_core::{MockSignal, MockTarget, Unit};
        let mut board = MockTarget::new("bench".parse().unwrap());
        for name in ["left", "right"] {
            board
                .add_signal(
                    MockSignal::u64(name.parse().unwrap(), Unit::Count, |_| 1)
                        .with_path("wheel.count"),
                )
                .unwrap();
        }
        let (mut desk, id, share) = signals_desk(board);
        let page = desk.signal_page(id, share, None, 0).unwrap();
        assert_eq!(page.signals.len(), 2);
        let watch =
            |path: Option<&str>, capability: Option<&str>, select: &[Step]| Command::Watch {
                path: path.map(Into::into),
                capability: capability.map(Into::into),
                select: select.to_vec(),
                rate_hz: 100,
                binding: None,
            };
        // A path is a label. The error says what to send instead.
        let error = desk
            .control(id, share, watch(Some("wheel.count"), None, &[]))
            .unwrap_err();
        assert!(error.message.contains("capability"), "{}", error.message);
        let field = [Step::Field("count".into())];
        for command in [
            watch(None, None, &[]),
            watch(Some("wheel.count"), Some("left"), &[]),
            watch(Some("wheel.count"), None, &field),
            watch(None, None, &field),
            watch(None, Some("left"), &field),
            watch(None, Some("missing"), &[]),
            watch(None, Some("not an id"), &[]),
        ] {
            assert!(
                desk.control(id, share, command.clone()).is_err(),
                "{command:?}"
            );
        }
        assert!(desk.active().work.rows.is_empty());

        // Each listed reference starts its own watch, before either has a key.
        let mut keys = vec![];
        for signal in &page.signals {
            assert!(signal.key.is_none() && signal.path == "wheel.count");
            let id_text = signal.capability.as_deref();
            let command = watch(None, id_text, &signal.select);
            let applied = desk.control(id, share, command.clone()).unwrap();
            assert_eq!(applied.command, command);
            keys.push(applied.key.unwrap());
            let work = &desk.active().work;
            let row = work.nodes[work.rows.last().unwrap().node].signal.as_ref();
            assert_eq!(Some(row.unwrap().id.as_str()), id_text);
            // A second request for it is refused, not retuned.
            let error = desk.control(id, share, command).unwrap_err();
            assert!(error.message.contains("Already watched"));
        }
        assert_ne!(keys[0], keys[1]);
        assert_eq!(desk.active().work.rows.len(), 2);
        let listed = desk.signal_page(id, share, None, 0).unwrap().signals;
        assert_eq!(
            listed
                .iter()
                .map(|s| s.key.clone().unwrap())
                .collect::<Vec<_>>(),
            keys
        );
        for key in &keys {
            let plot = Command::Plot {
                key: key.clone(),
                chart_id: None,
            };
            desk.control(id, share, plot).unwrap();
        }
    }

    #[test]
    fn indexed_declaration_and_nested_field_cannot_alias_in_automation() {
        use verlet_core::{Descriptor, Length, MockSignal, MockTarget, ScalarType};
        let mut board = MockTarget::new("bench".parse().unwrap());
        let row = Descriptor::array(Descriptor::scalar(ScalarType::U64), Length::Fixed(2));
        for (name, path, shape) in [
            (
                "grid",
                "axes",
                Descriptor::array(row.clone(), Length::Fixed(2)),
            ),
            ("bank", "axes[1]", row),
        ] {
            board
                .add_signal(
                    MockSignal::structured(name.parse().unwrap(), shape, |_| {
                        panic!("ambiguous watch must never reach the device")
                    })
                    .with_path(path),
                )
                .unwrap();
        }
        let (mut desk, id, share) = signals_desk(board);
        let path = "axes[1][0]";
        let page = desk.signal_page(id, share, Some(path.into()), 0).unwrap();
        assert_eq!(page.signals.len(), 2);
        assert!(desk.watch_target(Some(path), None, &[]).is_err());
        // The typed forms keep the literal index apart from the selection.
        let typed = |s: &Signal| {
            desk.watch_target(None, s.capability.as_deref(), &s.select)
                .unwrap()
        };
        assert_eq!(page.signals[0].select, [Step::Index(1), Step::Index(0)],);
        assert_eq!(page.signals[1].select, [Step::Index(0)]);
        assert_ne!(typed(&page.signals[0]), typed(&page.signals[1]));
        assert!(desk.active().work.rows.is_empty());
    }

    #[test]
    fn automation_pages_unexpanded_arrays_and_watches_by_exact_path() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use verlet_core::{
            Descriptor, Field, Length, MockSignal, MockTarget, ScalarType, Selector, Value,
        };
        let mut board = MockTarget::new("bench".parse().unwrap());
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let sample = Descriptor::record(
            "Motor",
            vec![Field::new("speed", Descriptor::scalar(ScalarType::U64))],
        );
        let motors = Descriptor::array(sample, Length::AtMost(1_000_000));
        board
            .add_signal(
                MockSignal::structured(
                    "motor_bank".parse().unwrap(),
                    Descriptor::array(motors, Length::Fixed(2)),
                    move |_| {
                        counter.fetch_add(1, Ordering::Relaxed);
                        let values = (0..100)
                            .map(|n| Value::Record([("speed".into(), Value::U64(n))].into()))
                            .collect();
                        Ok(Value::Array(vec![
                            Value::Array(vec![]),
                            Value::Array(values),
                        ]))
                    },
                )
                .with_path("drive.axes"),
            )
            .unwrap();
        let (mut desk, id, share) = signals_desk(board);
        let before = desk.active().work.nodes.len();
        assert!(before < 1000, "large array expanded during discovery");
        let page = desk
            .signal_page(id, share, Some("SpEEd".into()), 999_999)
            .unwrap();
        assert_eq!(page.next_offset, Some(1_000_031));
        assert_eq!(page.signals[0].path, "drive.axes[0][999999].speed");
        assert_eq!(page.signals[1].path, "drive.axes[1][0].speed");
        let branch = desk
            .signal_page(id, share, Some("axes[1]".into()), 98)
            .unwrap();
        assert_eq!(branch.signals[0].path, "drive.axes[1][98].speed");
        assert_eq!(branch.next_offset, Some(130));
        let path = "drive.axes[1][98].speed";
        let page = desk.signal_page(id, share, Some(path.into()), 0).unwrap();
        assert_eq!(page.signals.len(), 1);
        assert!(page.signals[0].key.is_none());
        assert!(
            desk.signal_page(id, share, Some("current".into()), 0)
                .unwrap()
                .signals
                .is_empty()
        );
        assert_eq!(desk.active().work.nodes.len(), before);
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        assert!(
            desk.watch_target(Some("drive.axes[2][98].speed"), None, &[])
                .is_err()
        );
        let key = desk
            .control(
                id,
                share,
                Command::Watch {
                    path: Some(path.into()),
                    capability: None,
                    select: vec![],
                    rate_hz: 100,
                    binding: None,
                },
            )
            .unwrap()
            .key
            .unwrap();
        desk.active()
            .narrow("no visible fields".into(), Default::default());
        desk.control(
            id,
            share,
            Command::Formula {
                key: "double_speed".into(),
                expression: format!("{key} + {key}"),
                chart_id: None,
                driver: None,
                previous: BTreeMap::new(),
            },
        )
        .unwrap();
        assert_eq!(
            desk.desktop_snapshot(id).unwrap().formulas[0].key,
            "double_speed"
        );
        let page = desk.signal_page(id, share, None, 1_000_098).unwrap();
        assert_eq!(page.signals[0].key.as_ref(), Some(&key));
        let w = &desk.active().work;
        let selected = w.nodes[w.rows[0].node].signal.as_ref().unwrap();
        assert_eq!(selected.id.as_str(), "motor_bank");
        assert_eq!(
            selected.selection,
            [
                Selector::Index(1),
                Selector::Index(98),
                Selector::Field("speed".into())
            ]
        );
    }

    #[test]
    fn edits_use_native_undo_and_snapshot_colors_and_leave_readers_intact() {
        let mut desk = demo_desk();
        let id = desk.selected_view_id().unwrap();
        let share = "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap();
        let before = desk.desktop_snapshot(id).unwrap();
        let chart = &before.charts[0];
        let old = &chart.traces[0];
        let key = old.key.clone();
        let edit = |edit| Command::Edit {
            chart_id: chart.id,
            edit,
        };
        let color = |s: &str| {
            edit(ChartEdit::Color {
                key: key.clone(),
                color: s.into(),
            })
        };
        desk.control(id, share, color("hsl(32,100%,50%)")).unwrap();
        assert!(desk.control(id, share, color("invalid")).is_err());
        assert!(
            desk.control(id, share, edit(ChartEdit::Resize { height: 5 }))
                .is_err()
        );
        assert_eq!(
            desk.desktop_snapshot(id).unwrap().charts[0].traces[0].color,
            "#ff8800"
        );
        desk.control(id, share, Command::Undo {}).unwrap();
        assert_eq!(
            desk.desktop_snapshot(id).unwrap().charts[0].traces[0].color,
            old.color
        );
        let hide = edit(ChartEdit::Hide { key: key.clone() });
        for _ in 0..2 {
            desk.control(id, share, hide.clone()).unwrap();
            assert!(!desk.desktop_snapshot(id).unwrap().charts[0].traces[0].visible);
        }
        desk.control(id, share, Command::Undo {}).unwrap();
        assert!(desk.desktop_snapshot(id).unwrap().charts[0].traces[0].visible);
        let duplicated = desk
            .control(id, share, edit(ChartEdit::Duplicate {}))
            .unwrap()
            .chart_id
            .unwrap();
        assert_ne!(duplicated, chart.id);
        desk.control(
            id,
            share,
            Command::Edit {
                chart_id: duplicated,
                edit: ChartEdit::Close {},
            },
        )
        .unwrap();
        assert_eq!(
            desk.desktop_snapshot(id).unwrap().charts.len(),
            before.charts.len()
        );
        assert!(
            desk.active()
                .work
                .rows
                .iter()
                .all(crate::model::Row::running)
        );
        desk.control(
            id,
            share,
            Command::Show {
                destination: Destination::States,
            },
        )
        .unwrap();
        assert_eq!(
            desk.desktop_snapshot(id).unwrap().page,
            verlet_inspect::snapshot::Page::States
        );
        assert!(
            desk.control(
                id,
                share,
                Command::Seek {
                    position_us: Time(0)
                }
            )
            .is_err()
        );
    }

    #[test]
    fn preparing_does_no_io_and_clients_cannot_accept_or_replace_the_prompt() {
        use verlet_inspect::Proposal;
        let mut desk = demo_desk();
        let id = desk.selected_view_id().unwrap();
        let share = "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap();
        for name in ["", "/tmp/run", "..", "file.mcap", "a\\b", " name", "a\nb"] {
            let proposal = Proposal::Record { name: name.into() };
            assert!(
                desk.control(id, share, Command::Prepare { proposal })
                    .is_err()
            );
            assert!(desk.review.is_none());
        }
        for proposal in [
            Proposal::Record {
                name: "step response".into(),
            },
            Proposal::SaveWorkspace {
                name: "bench".into(),
            },
            Proposal::UpdateWatch {
                key: "speed".into(),
                rate_hz: 50,
                binding: None,
            },
            Proposal::Trigger {
                key: "speed".into(),
                level: Some("-2".into()),
                hysteresis: None,
                falling: true,
                before_ms: 150,
                after_ms: 400,
            },
            Proposal::StopWatch {
                key: "speed".into(),
            },
            Proposal::RemoveWatch {
                key: "speed".into(),
            },
        ] {
            let cmd = Command::Prepare {
                proposal: proposal.clone(),
            };
            assert!(
                desk.control(id, share, cmd.clone())
                    .unwrap()
                    .awaiting_confirmation
            );
            assert_eq!(desk.control(id, share, cmd).unwrap_err().code, Code::Busy);
            assert_eq!(
                desk.control(id, share, Command::Select {})
                    .unwrap_err()
                    .code,
                Code::Busy
            );
            assert_eq!(desk.desktop_snapshot(id).unwrap().pending, Some(proposal));
            assert!(desk.media.job.is_none() && desk.dashboard.saving.is_none());
            assert!(desk.active().work.trigger.status().is_none());
            assert_eq!(desk.active().work.rows[0].options.rate_hz, 100);
            assert_eq!(desk.active().work.rows.len(), 2);
            assert!(
                desk.active()
                    .work
                    .rows
                    .iter()
                    .all(crate::model::Row::running)
            );
            desk.review = None;
        }
        assert!(serde_json::from_str::<Command>(r#"{"action":"confirm"}"#).is_err());
        assert!(
            serde_json::from_str::<Command>(
                r#"{"action":"prepare","proposal":{"kind":"record","name":"test","confirm":true}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn replay_controls_keep_source_times_and_refuse_live_watches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay.mcap");
        sample_file(&path);
        let mut desk = demo_desk();
        let file = Playback::open(&path).unwrap();
        let id = file.charts.document.view_id;
        let share = "f09179fd-3d9d-44fb-86aa-957f89e30c7a".parse().unwrap();
        desk.media.files.push(file);
        desk.control(id, share, Command::Select {}).unwrap();
        let page = desk
            .signal_page(id, share, Some("SPEED".into()), 0)
            .unwrap();
        let key = page.signals[0].key.clone().unwrap();
        assert!(page.signals[0].bindings.is_empty());
        let snapshot = desk.desktop_snapshot(id).unwrap();
        let chart = &snapshot.charts[0];
        let first = chart.traces[0]
            .window
            .as_ref()
            .unwrap()
            .displayed
            .as_ref()
            .unwrap()
            .time_us;
        let set = desk
            .control(
                id,
                share,
                Command::Cursors {
                    chart_id: chart.id,
                    key: key.clone(),
                    a_us: Time(first + 20_000),
                    b_us: Time(first),
                },
            )
            .unwrap();
        assert_eq!(set.cursors_us, Some([Time(first + 20_000), Time(first)]));
        assert!(
            desk.control(
                id,
                share,
                Command::Watch {
                    path: Some("motor.state.speed".into()),
                    capability: None,
                    select: vec![],
                    rate_hz: 10,
                    binding: None
                }
            )
            .is_err()
        );
        desk.control(id, share, Command::Resume {}).unwrap();
        assert!(desk.playback().charts.selection.is_none());
        desk.control(id, share, Command::Freeze {}).unwrap();
        assert!(!desk.playback().playing(Instant::now()));
        let end = desk.playback().recording.duration_us();
        desk.control(
            id,
            share,
            Command::Seek {
                position_us: Time(end),
            },
        )
        .unwrap();
        assert!(
            desk.control(
                id,
                share,
                Command::Seek {
                    position_us: Time(end + 1)
                }
            )
            .is_err()
        );
        assert_eq!(desk.playback().position(Instant::now()), end);
        assert!(!desk.playback().playing(Instant::now()));
        let plotted = desk
            .control(
                id,
                share,
                Command::Plot {
                    key,
                    chart_id: None,
                },
            )
            .unwrap();
        assert_ne!(plotted.chart_id, Some(chart.id));
        assert_eq!(
            desk.playback().charts.list().len(),
            snapshot.charts.len() + 1
        );
    }

    #[test]
    fn failed_commands_leave_the_layout_and_live_subscriptions_unchanged() {
        let mut desk = demo_desk();
        let id = desk.selected_view_id().unwrap();
        let share = "c9315616-9151-4e93-8b57-b34dcbf1bbdb".parse().unwrap();
        let chart = desk.active().work.charts.list()[0].id.0;
        let before = desk.desktop_snapshot(id).unwrap();
        for command in [
            Command::Focus {
                chart_id: Some(usize::MAX),
            },
            Command::Plot {
                key: "speed".into(),
                chart_id: Some(chart),
            },
            Command::Watch {
                path: Some("motor.state.speed".into()),
                capability: None,
                select: vec![],
                rate_hz: 25,
                binding: None,
            },
            Command::Watch {
                path: Some("drive.status.mode".into()),
                capability: None,
                select: vec![],
                rate_hz: 0,
                binding: None,
            },
            Command::Watch {
                path: Some("0x20000000".into()),
                capability: None,
                select: vec![],
                rate_hz: 100,
                binding: None,
            },
            Command::Formula {
                key: "bad".into(),
                expression: "speed - current".into(),
                driver: Some("speed".into()),
                previous: Default::default(),
                chart_id: None,
            },
            Command::Cursors {
                chart_id: chart,
                key: "speed".into(),
                a_us: Time(0),
                b_us: Time(u64::MAX),
            },
        ] {
            assert!(
                desk.control(id, share, command.clone()).is_err(),
                "{command:?}"
            );
        }
        desk.dashboard.open = true;
        assert_eq!(
            desk.control(id, share, Command::Freeze {})
                .unwrap_err()
                .code,
            Code::Busy
        );
        let after = desk.desktop_snapshot(id).unwrap();
        assert_eq!(after.charts, before.charts);
        assert_eq!(after.formulas, before.formulas);
        assert_eq!(after.source, before.source);
    }
}
