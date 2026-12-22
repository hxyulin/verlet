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
use verlet_core::WatchOptions;
use verlet_desktop::derived::Alignment;
use verlet_inspect::{
    Applied, Code, Command, Error, ShareId, Signal, Signals,
    snapshot::{Time, ViewId},
};

fn invalid(message: impl AsRef<str>) -> Error {
    Error::new(Code::InvalidRequest, message.as_ref())
}

fn chart_missing() -> Error {
    Error::new(Code::ChartUnavailable, "Unknown chart in this tab")
}

fn resolve(active: Active<'_>, inputs: &Inputs, key: &str) -> Result<SignalId, Error> {
    let charts = active.charts();
    inputs
        .get(key)
        .map(|i| i.id)
        .or_else(|| charts.definitions().find(|d| d.key == key).map(|d| d.id))
        .filter(|&id| charts.missing(id).is_none())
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
        let signal = |i, path: &str, d: &verlet_core::Descriptor, bindings| Signal {
            path: path.into(),
            key: keys.get(&SignalId::Raw(i)).cloned(),
            ty: d.ty.to_string(),
            unit: d.unit.as_ref().map(ToString::to_string),
            bindings,
        };
        const PAGE: usize = 32;
        let mut signals: Vec<_> = match active {
            Active::Live(w) => w
                .nodes
                .iter()
                .enumerate()
                .filter_map(|(i, n)| {
                    let s = n.signal.as_ref()?;
                    (!s.routes.is_empty() && matches(&n.path)).then(|| {
                        signal(
                            i,
                            &n.path,
                            &s.descriptor,
                            s.routes.iter().map(ToString::to_string).collect(),
                        )
                    })
                })
                .skip(offset)
                .take(PAGE + 1)
                .collect(),
            Active::Replay(p) => p
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches(&t.name))
                .skip(offset)
                .take(PAGE + 1)
                .map(|(i, t)| signal(i, &t.name, &t.descriptor, vec![]))
                .collect(),
        };
        let next_offset = (signals.len() > PAGE).then(|| offset + PAGE);
        signals.truncate(PAGE);
        Ok(Signals {
            share_id,
            signals,
            next_offset,
        })
    }

    pub(crate) fn control_dialog_open(&self) -> bool {
        self.dashboard.open
            || self.experiment.show
            || self.offline_sets.show
            || self.opening.is_some()
            || self.setup.is_some()
            || self.watch_warning.is_some()
            || self.formula.is_some()
            || self.analysis.is_some()
    }

    pub(crate) fn control(
        &mut self,
        id: ViewId,
        share_id: ShareId,
        command: Command,
    ) -> Result<Applied, Error> {
        if self.control_dialog_open() {
            return Err(Error::new(
                Code::Busy,
                "Finish the open desktop dialog first",
            ));
        }
        let mut result = Applied {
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
                rate_hz,
                binding,
            } => {
                if !matches!(active, Active::Live(_)) {
                    return Err(invalid("Only live tabs can add a watch"));
                }
                result.key = self.add_catalog_watch(path, *rate_hz, binding.as_deref())?;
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

    fn add_catalog_watch(
        &mut self,
        path: &str,
        rate_hz: u32,
        binding: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let tab = &self.tabs[self.current];
        if !tab.connected || self.count() >= MAX_ROWS {
            return Err(invalid("Reconnect the tab or free a watch row"));
        }
        let w = &tab.work;
        let mut indices = w
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.path == path && n.signal.as_ref().is_some_and(|s| !s.routes.is_empty())
            })
            .map(|(i, _)| i);
        let index = indices
            .next()
            .ok_or_else(|| invalid("Choose a subscribable path from signals"))?;
        if indices.next().is_some() || w.row(index).is_some() {
            return Err(invalid(
                "Path is ambiguous or already watched. Plot existing watches by key.",
            ));
        }
        let mut options = WatchOptions::new(rate_hz);
        if let Some(binding) = binding {
            options = options.binding(binding.parse().map_err(|_| invalid("Invalid binding ID"))?);
        }
        let work = &mut self.tabs[self.current].work;
        work.watch(index, options, true, &self.pump)
            .map_err(invalid)?;
        let key = Active::Live(work)
            .inputs()
            .into_iter()
            .find(|(_, i)| i.id == SignalId::Raw(index))
            .map(|(k, _)| k);

        Ok(key)
    }

    fn show_chart_page(&mut self) {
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
                    path: "motor.state.speed".into(),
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
                path: "motor.state.speed".into(),
                rate_hz: 25,
                binding: None,
            },
            Command::Watch {
                path: "drive.status.mode".into(),
                rate_hz: 0,
                binding: None,
            },
            Command::Watch {
                path: "0x20000000".into(),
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
