//! Capture the published desktop state. Never start acquisition or a formula job here.
use super::{Board, Viewport};
use crate::{
    Desk,
    charts::{Chart, Definition, Page, Side, SignalId, Trace},
    history::{Event, Scalar},
    plot::visible,
    workspace::Active,
};
use std::{
    collections::HashMap,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use verlet_core::{ScalarType, Type};
use verlet_desktop::{derived::Alignment, snapshot as api};

struct CapturedWindow {
    data: crate::history::History,
    bounds: crate::plot::Window,
    ty: Option<Type>,
}

// Pair each populated window in chart order with its immutable source data.
pub(crate) struct Draft {
    snapshot: api::Snapshot,
    windows: Vec<CapturedWindow>,
}
impl Draft {
    pub(crate) fn finish(self) -> api::Snapshot {
        self.summarize(None)
    }
    pub(crate) fn summarize(
        mut self,
        mut history: Option<&mut verlet_inspect::ChartHistory>,
    ) -> api::Snapshot {
        let summaries = self
            .snapshot
            .charts
            .iter_mut()
            .flat_map(|c| &mut c.traces)
            .filter_map(|t| Some((&t.key, t.window.as_mut()?)));
        for ((key, summary), window) in summaries.zip(self.windows) {
            let events = visible(&window.data, window.bounds);
            for e in events.iter() {
                match e {
                    Event::Sample(_) => summary.samples += 1,
                    Event::Gap { count, .. } => {
                        summary.gaps += 1;
                        summary.missing = summary.missing.saturating_add(count);
                    }
                    Event::WarmingUp { .. } => summary.warming_up += 1,
                    Event::Invalid { .. } => summary.invalid += 1,
                }
            }
            if let Some(history) = history.as_deref_mut() {
                history.push(
                    key,
                    summary,
                    events.iter().enumerate().map(|(i, e)| {
                        let mut value = observation(e, window.ty.as_ref());
                        value.break_before = events.break_before(i);
                        value
                    }),
                );
            }
        }
        self.snapshot
    }
}

impl Desk {
    pub(crate) fn selected_view_id(&self) -> Option<api::ViewId> {
        if self.on_home() {
            return None;
        }
        self.bench()
            .map(|b| b.view_id)
            .or_else(|| self.board().map(|b| b.charts().document.view_id))
    }

    pub(crate) fn selected_snapshot_json(&self, id: api::ViewId) -> Result<String, String> {
        if self.selected_view_id() != Some(id) {
            return Err("The selected tab changed".into());
        }
        serde_json::to_string(&self.desktop_snapshot(id)?).map_err(|e| e.to_string())
    }

    /// Resolve the original tab directly. Never fall back to another tab on the same session.
    pub(crate) fn desktop_snapshot(&self, id: api::ViewId) -> Result<api::Snapshot, &'static str> {
        self.draft_snapshot(id, None).map(Draft::finish)
    }

    pub(crate) fn draft_snapshot(
        &self,
        id: api::ViewId,
        chart: Option<usize>,
    ) -> Result<Draft, &'static str> {
        let mut windows = Vec::new();
        let selected = self.selected_view_id() == Some(id);
        let now = Instant::now();
        let captured_unix_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| d.as_micros().try_into().ok())
            .ok_or("Invalid host clock")?;
        if let Some(b) = self.dashboard.benches.iter().find(|b| b.view_id == id) {
            return Ok(Draft {
                windows,
                snapshot: api::Snapshot {
                    schema: api::Schema::V1,
                    pending: None,
                    firmware: None,
                    view_id: id,
                    selected,
                    captured_unix_us,
                    workspace: Some(b.loaded.file.name.clone()),
                    source: api::Source::Offline {
                        chip: b.hardware().chip.clone(),
                        indexed: b.indexed(),
                        ready: b.count(),
                        total: b.rows.len(),
                    },
                    page: api::Page::Offline,
                    charts: vec![],
                    formulas: vec![],
                    selection: None,
                    chart_error: b.error.clone(),
                },
            });
        }
        let tab = self
            .tabs
            .iter()
            .find(|t| t.work.charts.document.view_id == id);
        let active = if let Some(tab) = tab {
            Active::Live(&tab.work)
        } else {
            let file = self
                .media
                .files
                .iter()
                .find(|p| p.charts.document.view_id == id)
                .ok_or("View closed")?;
            Active::Replay(file)
        };
        let book = active.charts();
        let mut keys: HashMap<_, _> = active
            .inputs()
            .into_iter()
            .map(|(key, input)| (input.id, key))
            .collect();
        let formulas = book
            .definitions()
            .map(|d| {
                keys.insert(d.id, d.key.clone());
                formula(d)
            })
            .collect();
        let (board, source) = match active {
            Active::Live(w) => (
                Board::Live(w),
                api::Source::Live {
                    connected: tab.is_some_and(|t| t.connected),
                    recording: self.media.job.as_ref().is_some_and(|j| j.session == w.id),
                    trigger: match w.trigger.status() {
                        Some(crate::acquire::Status::Armed) => Some(api::TriggerStatus::Armed),
                        Some(crate::acquire::Status::Collecting(_)) => {
                            Some(api::TriggerStatus::Collecting)
                        }
                        None => w
                            .trigger
                            .capture
                            .as_ref()
                            .map(|_| api::TriggerStatus::Captured),
                    },
                    frozen: w.frozen,
                    watches: watches(w, &keys)?,
                },
            ),
            Active::Replay(p) => {
                let position_us = p.position(now);
                (
                    Board::Replay(p, position_us),
                    api::Source::Replay {
                        position_us,
                        duration_us: p.recording.duration_us(),
                        playing: p.playing(now),
                        speed: p.speed,
                    },
                )
            }
        };
        let charts = book
            .list()
            .iter()
            .filter(|c| chart.is_none_or(|id| id == c.id.0))
            .map(|c| board.snapshot_chart(c, &keys, &mut windows))
            .collect::<Result<_, _>>()?;
        let selection = book.selection.as_ref().and_then(|s| {
            Some(api::Selection {
                chart: s.focus.chart.0,
                signal: keys.get(&s.focus.signal)?.clone(),
                clock: s.focus.clock.into(),
                cursors_us: s.at.map(api::Time),
                active: s.active,
            })
        });
        Ok(Draft {
            windows,
            snapshot: api::Snapshot {
                schema: api::Schema::V1,
                view_id: id,
                selected,
                pending: self
                    .review
                    .as_ref()
                    .filter(|r| r.view == id)
                    .map(|r| r.proposal.clone()),
                captured_unix_us,
                firmware: tab
                    .and_then(|t| t.work.session.firmware_status())
                    .map(|status| {
                        use verlet_core::{elf::hex, probe::Health};
                        api::Firmware {
                            health: match status.health {
                                Health::Matched => api::FirmwareHealth::Matched,
                                Health::Unavailable => api::FirmwareHealth::Unavailable,
                                Health::WrongFirmware => api::FirmwareHealth::WrongFirmware,
                                Health::Restarted => api::FirmwareHealth::Restarted,
                                Health::Disconnected => api::FirmwareHealth::Disconnected,
                            },
                            expected_build_id: hex(&status.expected.build_id),
                            confirmed_build_id: status.observed.map(|id| hex(&id.build_id)),
                            boot_id: status
                                .observed
                                .filter(|id| id.boot_id != 0)
                                .map(|id| id.boot_id.to_string()),
                            last_confirmed_ms_ago: status.last_confirmed.map(|when| {
                                u64::try_from(when.elapsed().as_millis()).unwrap_or(u64::MAX)
                            }),
                        }
                    }),
                workspace: book.document.name().map(str::to_owned),
                source,
                page: match book.page {
                    Page::Charts => api::Page::Charts,
                    Page::Model => api::Page::Model,
                    Page::States => api::Page::States,
                },
                charts,
                formulas,
                selection,
                chart_error: book.error.clone().or_else(|| book.calculation_error()),
            },
        })
    }
}

fn formula(d: &Definition) -> api::Formula {
    api::Formula {
        key: d.key.clone(),
        expression: d.expression.clone(),
        driver: d.sampling.as_ref().map(|s| s.driver.clone()),
        alignment: d
            .sampling
            .iter()
            .flat_map(|s| &s.align)
            .map(|(name, mode)| {
                (
                    name.clone(),
                    match *mode {
                        Alignment::Exact => api::Alignment::Exact,
                        Alignment::Previous { max_age_us } => {
                            api::Alignment::Previous { max_age_us }
                        }
                    },
                )
            })
            .collect(),
    }
}

fn watches(
    w: &crate::Workspace,
    keys: &HashMap<SignalId, String>,
) -> Result<Vec<api::Watch>, &'static str> {
    w.rows
        .iter()
        .map(|row| {
            let node = &w.nodes[row.node];
            let desc = &node.signal.as_ref().expect("watched scalar").descriptor;
            Ok(api::Watch {
                key: keys
                    .get(&SignalId::Raw(row.node))
                    .ok_or("Missing watch key")?
                    .clone(),
                path: node.path.clone(),
                ty: desc.ty.to_string(),
                unit: desc.unit.as_ref().map(ToString::to_string),
                clock: row.clock.into(),
                binding: row.binding.to_string(),
                rate_hz: row.options.rate_hz,
                running: row.running(),
                failure: row.failure.clone(),
                missing: row.missing,
                latest: row
                    .live
                    .events
                    .last()
                    .map(|e| observation(Event::from(e), Some(&desc.ty))),
            })
        })
        .collect()
}

impl Board<'_> {
    fn snapshot_chart(
        self,
        c: &Chart,
        keys: &HashMap<SignalId, String>,
        windows: &mut Vec<CapturedWindow>,
    ) -> Result<api::Chart, &'static str> {
        let book = self.charts();
        let view = self.chart_view(c, self.viewport(c.clock));
        let cursor = self.inspection(c.clock, view).at;
        let shown = book.document.dock.visible(crate::docking::Panel::Analysis)
            && book.page == Page::Charts
            && book.maximized().is_none_or(|id| id == c.id);
        Ok(api::Chart {
            height: c.height,
            id: c.id.0,
            title: c.name(),
            visible: shown,
            clock: c.clock.into(),
            start_us: view.window.start,
            end_us: view.window.at(1.),
            playhead_us: view.playhead.map(api::Time),
            cursor_us: cursor.map(api::Time),
            traces: c
                .traces
                .iter()
                .map(|t| {
                    let key = keys.get(&t.signal).ok_or("Missing chart signal")?;
                    let missing = book.missing(t.signal);
                    let label = if !t.label.is_empty() {
                        &t.label
                    } else if missing.is_some() {
                        key
                    } else {
                        self.trace_label(t)
                    };
                    Ok(api::Trace {
                        color: t.color.to_string(),
                        key: key.clone(),
                        path: (missing.is_none() && t.signal.raw().is_some())
                            .then(|| self.name(t.signal).to_owned()),
                        label: label.to_owned(),
                        unit: t.unit.as_ref().map(ToString::to_string),
                        axis: match t.side {
                            Side::Left => api::Axis::Left,
                            Side::Right => api::Axis::Right,
                        },
                        visible: c.visible(t),
                        unavailable: missing.map(|(key, why)| format!("{key}: {why}")),
                        window: if shown && c.visible(t) && missing.is_none() {
                            self.snapshot_window(t, view, cursor, windows)
                        } else {
                            None
                        },
                    })
                })
                .collect::<Result<_, &'static str>>()?,
        })
    }

    fn snapshot_window(
        self,
        t: &Trace,
        view: Viewport,
        cursor: Option<u64>,
        windows: &mut Vec<CapturedWindow>,
    ) -> Option<api::Window> {
        let ty = t.signal.raw().map(|_| &self.descriptor(t.signal).ty);
        let data = if ty.is_some() {
            self.history(t.signal, view.window)
        } else {
            self.charts().calculated(t.signal)?
        };
        let truncated = self
            .charts()
            .driver(t.signal)
            .is_some_and(|raw| match self {
                Self::Live(w) => w
                    .charts
                    .display_input(raw)
                    .or_else(|| w.row(raw).map(|r| r.visible().clone()))
                    .and_then(|s| s.before_us)
                    .is_some_and(|us| us >= view.window.start),
                Self::Replay(p, _) => {
                    p.track_range(&p.tracks[raw], view.window).len() > crate::reader::LIMIT
                }
            });
        let summary = api::Window {
            truncated,
            samples: 0,
            gaps: 0,
            missing: 0,
            warming_up: 0,
            invalid: 0,
            pending: data.waiting().is_some(),
            displayed: self
                .readout(&data, view, cursor)
                .map(|e| observation(e, ty)),
        };
        windows.push(CapturedWindow {
            data,
            bounds: view.window,
            ty: ty.cloned(),
        });
        Some(summary)
    }
}

fn observation(e: Event<'_>, ty: Option<&Type>) -> api::Observation {
    let event = match e {
        Event::Sample(s) => api::Event::Sample {
            sequence: s.sequence,
            value: scalar(s.value, ty),
        },
        Event::Gap { count, reason, .. } => api::Event::Gap {
            count,
            code: reason.code().into(),
            reason: reason.to_string(),
        },
        Event::Invalid { reason, .. } => api::Event::Invalid {
            reason: reason.into(),
        },
        Event::WarmingUp { .. } => api::Event::WarmingUp,
    };
    api::Observation {
        break_before: false,
        time_us: e.time(),
        event,
    }
}

// The plot unifies raw integers and calculation results as i128. Only raw
// observations carry a descriptor. Derived integers retain the full i128.
fn scalar(value: Scalar, ty: Option<&Type>) -> api::Scalar {
    use api::Scalar as S;
    match value {
        Scalar::Bool(v) => S::Bool(v),
        Scalar::Single(v) => S::F32(v),
        Scalar::Float(v) => S::F64(v),
        Scalar::Integer(v) => match ty {
            Some(Type::Scalar(ScalarType::U8)) => S::U8(v as u8),
            Some(Type::Scalar(ScalarType::U16)) => S::U16(v as u16),
            Some(Type::Scalar(ScalarType::U32)) => S::U32(v as u32),
            Some(Type::Scalar(ScalarType::U64)) => S::U64(v as u64),
            Some(Type::Scalar(ScalarType::I8)) => S::I8(v as i8),
            Some(Type::Scalar(ScalarType::I16)) => S::I16(v as i16),
            Some(Type::Scalar(ScalarType::I32)) => S::I32(v as i32),
            _ => S::I128(v),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        charts::Edit,
        media::Playback,
        model::Snapshot as History,
        tests::{demo_desk, sample_file},
    };
    use verlet_core::{ClockSource, GapReason, Sample, Value, WatchEvent};

    fn capture(desk: &Desk) -> api::Snapshot {
        let json = desk
            .selected_snapshot_json(desk.selected_view_id().unwrap())
            .unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn sample(time_us: u64, value: f32) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence: time_us,
            time_us,
            value: Value::F32(value),
        })
    }

    #[test]
    fn frozen_chart_pinned_gap_and_latest_watch_are_independent() {
        let mut desk = demo_desk();
        let w = &mut desk.active().work;
        w.rows[0].live = History::new(
            [
                sample(10, 1.0),
                WatchEvent::Gap {
                    time_us: 20,
                    sequence: 11,
                    count: 3,
                    reason: GapReason::BufferOverrun,
                },
                sample(30, 2.0),
            ]
            .into(),
        );
        w.rows[0].live.before_us = Some(5);
        w.freeze();
        w.rows[0].live = History::new([sample(40, 3.0)].into());
        let id = w.charts.document.view_id;
        let chart = w.charts.list()[1].id;
        let current = w.charts.list()[1].traces[0].signal;
        w.charts.edit(Edit::Toggle(chart, current)).unwrap();
        w.charts.pinned = Some((ClockSource::Target, 20));
        let snapshot = capture(&desk);
        assert_eq!(snapshot.view_id, id);
        assert!(snapshot.selected);
        let api::Source::Live {
            frozen: true,
            watches,
            ..
        } = snapshot.source
        else {
            panic!()
        };
        assert_eq!(watches[0].latest.as_ref().unwrap().time_us, 40);
        let trace = &snapshot.charts[0].traces[0];
        assert_eq!(trace.key, watches[0].key);
        let window = trace.window.as_ref().unwrap();
        assert_eq!((window.samples, window.gaps, window.missing), (2, 1, 3));
        assert!(window.truncated);
        assert!(matches!(
            window.displayed.as_ref().unwrap().event,
            api::Event::Gap { count: 3, .. }
        ));
        assert!(!snapshot.charts[1].traces[0].visible);
        assert!(snapshot.charts[1].traces[0].window.is_none());
        desk.active().work.charts.pinned = None;
        let snapshot = capture(&desk);
        let readout = snapshot.charts[0].traces[0]
            .window
            .as_ref()
            .unwrap()
            .displayed
            .as_ref()
            .unwrap();
        assert_eq!(readout.time_us, 30);
        assert!(desk.active().work.frozen);
        let mut server = verlet_inspect::Server::start(|| {}).unwrap();
        server.sync_views([id]);
        let share_id = server.share_id(id).unwrap();
        let store = server.history();
        let mut hidden = verlet_inspect::ChartHistory::default();
        let hidden_snapshot = desk
            .draft_snapshot(id, Some(chart.0))
            .unwrap()
            .summarize(Some(&mut hidden));
        assert_eq!(
            store
                .retain(share_id, &hidden_snapshot.charts[0], hidden)
                .unwrap_err()
                .code,
            verlet_inspect::Code::TraceUnavailable
        );
        let chart_id = snapshot.charts[0].id;
        let draft = desk.draft_snapshot(id, Some(chart_id)).unwrap();
        desk.active().work.follow();
        let mut history = verlet_inspect::ChartHistory::default();
        let frozen = draft.summarize(Some(&mut history));
        let capture_id = store.retain(share_id, &frozen.charts[0], history).unwrap();
        let events = store
            .query(verlet_inspect::HistoryQuery {
                share_id,
                capture_id,
                chart_id,
                key: trace.key.clone(),
                start_us: None,
                end_us: None,
                limit: 128,
            })
            .unwrap();
        assert!(events.truncated && !events.limited);
        assert_eq!(
            events.events.iter().map(|e| e.time_us).collect::<Vec<_>>(),
            [10, 20, 30]
        );
        assert!(matches!(
            events.events[1].event,
            api::Event::Gap { count: 3, .. }
        ));
        assert_eq!(events.events.last(), Some(readout));
        desk.close();
        assert!(desk.desktop_snapshot(id).is_err());
    }

    #[test]
    fn replay_uses_playhead_and_keeps_live_and_retired_handles_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.mcap");
        sample_file(&path);
        let mut desk = demo_desk();
        let live = desk.selected_view_id().unwrap();
        let mut file = Playback::open(&path).unwrap();
        let event = &file.recording.seek(0)[3];
        let elapsed = event.elapsed_us;
        let time = event.observation.time_us();
        file.seek(elapsed);
        desk.media.files.push(file);
        desk.media.selected = Some(0);
        let background = desk.desktop_snapshot(live).unwrap();
        assert!(!background.selected);
        assert!(desk.selected_snapshot_json(live).is_err());
        assert!(matches!(background.source, api::Source::Live { .. }));
        let snapshot = capture(&desk);
        assert!(
            matches!(snapshot.source, api::Source::Replay { position_us, playing: false, .. } if position_us == elapsed)
        );
        let chart = &snapshot.charts[0];
        assert_eq!(chart.playhead_us, Some(api::Time(time)));
        let window = chart.traces[0].window.as_ref().unwrap();
        assert_eq!(window.displayed.as_ref().unwrap().time_us, time);
        assert!(window.samples > 4);
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("capture.mcap")
        );
        desk.media.files[0] = desk.media.files[0].another_view().unwrap();
        assert!(desk.desktop_snapshot(snapshot.view_id).is_err());
    }

    #[test]
    fn wide_and_nonfinite_readings_survive_json() {
        for (value, ty, expected) in [
            (
                Scalar::Integer(i128::MAX),
                None,
                api::Scalar::I128(i128::MAX),
            ),
            (
                Scalar::Integer(u64::MAX.into()),
                Some(Type::Scalar(ScalarType::U64)),
                api::Scalar::U64(u64::MAX),
            ),
            (
                Scalar::Single(f32::INFINITY),
                Some(Type::Scalar(ScalarType::F32)),
                api::Scalar::F32(f32::INFINITY),
            ),
            (
                Scalar::Float(f64::NEG_INFINITY),
                None,
                api::Scalar::F64(f64::NEG_INFINITY),
            ),
        ] {
            let e = observation(
                Event::Sample(crate::history::Sample {
                    time_us: u64::MAX,
                    sequence: u64::MAX,
                    value,
                }),
                ty.as_ref(),
            );
            let json = serde_json::to_value(&e).unwrap();
            assert_eq!(json["time_us"], u64::MAX.to_string());
            assert!(json["value"]["value"].is_string());
            let decoded: api::Observation = serde_json::from_value(json).unwrap();
            assert_eq!(
                decoded.event,
                api::Event::Sample {
                    sequence: u64::MAX,
                    value: expected
                }
            );
        }
    }
}
