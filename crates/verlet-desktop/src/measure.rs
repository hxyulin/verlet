//! All cursor times are source microseconds. Measurements use the retained
//! observations, independent of viewport size, plotted coordinates and reduction.
use crate::{
    charts::{ChartId, SignalId},
    history::{Event, History, Sample, Scalar},
    plot::{Window, visible},
};
use std::{cell::RefCell, collections::HashMap};
use verlet_core::ClockSource;
pub use verlet_ui::measure::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    pub chart: ChartId,
    pub signal: SignalId,
    pub clock: ClockSource,
    pub isolated: Option<ChartId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Marker {
    Min,
    Max,
    Middle,
    Midrange,
}

#[derive(Clone, Copy)]
enum Drag {
    Handle,
    Range { start: u64, initial: [u64; 2] },
}

pub enum Annotation {
    Point(Sample),
    Reference(Scalar),
}

pub struct Note {
    pub signal: SignalId,
    pub name: String,
    pub kind: Annotation,
}

pub struct Selection {
    pub notes: Vec<Note>,
    pub name: String,
    pub level: String,
    pub focus: Focus,
    pub at: [u64; 2],
    pub active: usize,
    pub more: bool,
    pub marker: Option<Marker>,
    drag: Option<Drag>,
    inputs: HashMap<SignalId, History>,
    cache: RefCell<HashMap<SignalId, Stats>>,
}

impl Selection {
    pub fn start(
        focus: Focus,
        inputs: HashMap<SignalId, History>,
        window: Window,
        press: Option<u64>,
    ) -> Option<Self> {
        let events = visible(inputs.get(&focus.signal)?, window);
        let first = events.iter().find_map(Event::finite)?.time_us;
        let last = events.iter().rev().find_map(Event::finite)?.time_us;
        let quarter = (last - first) / 4;
        let at = if let Some(t) = press {
            [snap(events, t)?; 2]
        } else {
            [
                snap(events, first + quarter)?,
                snap(events, last - quarter)?,
            ]
        };
        Some(Self {
            notes: vec![],
            name: String::new(),
            level: String::new(),
            focus,
            at,
            active: usize::from(press.is_some()),
            more: false,
            marker: None,
            drag: press.map(|_| Drag::Handle),
            inputs,
            cache: RefCell::default(),
        })
    }

    pub fn focused(&self) -> &History {
        &self.inputs[&self.focus.signal]
    }

    pub fn reference(&self) -> Option<Scalar> {
        let raw = self.level.trim();
        if let Ok(n) = raw.parse() {
            return Some(Scalar::Integer(n));
        }
        raw.parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Scalar::Float)
    }

    pub fn annotate(&mut self, kind: Annotation) {
        if self.notes.len() >= 8 {
            return;
        }
        let name = self.name.trim().chars().take(32).collect::<String>();
        self.notes.push(Note {
            signal: self.focus.signal,
            name: if name.is_empty() {
                format!("Mark {}", self.notes.len() + 1)
            } else {
                name
            },
            kind,
        });
        self.name.clear();
        self.level.clear();
        self.more = false;
    }

    pub fn select(&mut self, focus: Focus) {
        if self.inputs.contains_key(&focus.signal) {
            self.focus = focus;
            self.marker = None;
            self.drag = None;
        }
    }

    pub fn stats(&self, id: SignalId) -> Option<Stats> {
        let data = self.inputs.get(&id)?;
        Some(
            self.cache
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| Stats::calculate(data, self.at))
                .clone(),
        )
    }

    fn update(&mut self, at: [u64; 2]) {
        if at != self.at {
            self.at = at;
            self.marker = None;
            self.cache.get_mut().clear();
        }
    }

    pub fn press(&mut self, us: u64, tolerance: u64) {
        let [a, b] = self.at;
        let (da, db) = (us.abs_diff(a), us.abs_diff(b));
        if da.min(db) > tolerance && us > a.min(b) && us < a.max(b) {
            self.drag = Some(Drag::Range {
                start: us,
                initial: self.at,
            });
        } else {
            if da != db {
                self.active = usize::from(db < da);
            }
            self.drag = Some(Drag::Handle);
            if da.min(db) > tolerance {
                self.drag_to(us);
            }
        }
    }
    pub fn release(&mut self) {
        self.drag = None;
    }
    pub fn drag_to(&mut self, us: u64) {
        let events = self.inputs[&self.focus.signal].events();
        let mut at = self.at;
        match self.drag {
            None => return,
            Some(Drag::Handle) => {
                if let Some(t) = snap(events, us) {
                    at[self.active] = t;
                }
            }
            Some(Drag::Range { start, initial }) => {
                let (Some(first), Some(last)) = (
                    events.iter().find_map(Event::finite),
                    events.iter().rev().find_map(Event::finite),
                ) else {
                    return;
                };
                let [a, b] = initial;
                let left = i128::from(first.time_us) - i128::from(a.min(b));
                let right = i128::from(last.time_us) - i128::from(a.max(b));
                if left > right {
                    return;
                }
                let shift = (i128::from(us) - i128::from(start)).clamp(left, right);
                at = initial.map(|v| snap(events, (i128::from(v) + shift) as u64).unwrap());
            }
        }
        self.update(at);
    }
    pub fn step(&mut self, forward: bool) {
        let events = self.inputs[&self.focus.signal].events();
        let mut at = self.at;
        let us = at[self.active];
        let next = if forward {
            events
                .slice(events.partition(|t| t <= us)..events.len())
                .iter()
                .find_map(Event::finite)
        } else {
            events
                .slice(0..events.partition(|t| t < us))
                .iter()
                .rev()
                .find_map(Event::finite)
        };
        if let Some(sample) = next {
            at[self.active] = sample.time_us;
            self.update(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, Sample, Value, WatchEvent};
    fn raw(data: std::sync::Arc<[WatchEvent]>) -> History {
        History::Raw(crate::model::Snapshot::new(data))
    }

    fn sample(us: u64, value: Value) -> WatchEvent {
        WatchEvent::Sample(Sample {
            sequence: us,
            time_us: us,
            value,
        })
    }
    fn counts(pairs: &[(u64, u64)]) -> History {
        raw(pairs
            .iter()
            .map(|&(t, y)| sample(t, Value::U64(y)))
            .collect())
    }
    fn focus(i: usize) -> Focus {
        Focus {
            chart: ChartId(1),
            signal: SignalId::Raw(i),
            clock: ClockSource::Target,
            isolated: None,
        }
    }

    #[test]
    fn compact_readings_keep_exact_counters_and_short_float_labels() {
        assert_eq!(compact(Scalar::Integer(i128::MAX)), i128::MAX.to_string());
        assert_eq!(compact(Scalar::Float(-0.03600025177001953)), "-0.036");
        assert_eq!(compact(Scalar::Single(11.32)), "11.32");
        assert_ne!(compact(Scalar::Float(1e-9)), "0");
    }

    #[test]
    fn exact_counter_extrema_and_reversed_delta_survive_zoom() {
        let base = u64::MAX - 8;
        let t = u64::MAX - 10_000;
        // The spike occupies 1 µs in a 10,000 µs window.
        let data = counts(&[
            (t, base),
            (t + 1, base + 5),
            (t + 2, base),
            (t + 3, base + 5),
            (t + 4, base + 1),
        ]);
        for span in [4, 10_000] {
            let window = Window { start: t, span };
            let mut s = Selection::start(
                focus(1),
                HashMap::from([(SignalId::Raw(1), data.clone())]),
                window,
                Some(t + 4),
            )
            .unwrap();
            s.drag_to(t);
            let stats = s.stats(SignalId::Raw(1)).unwrap();
            assert_eq!(stats.max.unwrap().time_us, t + 1);
            assert_eq!(stats.min.unwrap().time_us, t);
            let stats = s.stats(SignalId::Raw(1)).unwrap();
            assert_eq!(stats.delta(), "-1");
            assert_eq!(stats.read(Metric::PeakToPeak), "5");
            assert_eq!(stats.read(Metric::Mean), format!("{}.2", base + 2));
            assert_eq!(stats.read(Metric::Midrange), format!("{}.5", base + 2));
            assert_eq!(stats.read(Metric::StdDev), "2.315167");
            assert_eq!(stats.midrange(i128::from(base)), Some(2.5));
            assert_eq!(stats.valid, 5);
        }
    }

    #[test]
    fn gaps_and_nonfinite_values_never_supply_cursor_readings() {
        let data = raw([
            sample(0, Value::F32(-3.)),
            WatchEvent::Gap {
                sequence: 1,
                time_us: 10,
                count: 3,
                reason: GapReason::BufferOverrun,
            },
            sample(40, Value::F32(f32::NAN)),
            sample(50, Value::F32(f32::INFINITY)),
            sample(60, Value::F32(4.)),
        ]
        .into());
        let stats = Stats::calculate(&data, [0, 60]);
        assert_eq!((stats.valid, stats.invalid, stats.missing), (2, 2, 3));
        assert!(stats.partial && stats.middle.is_none());
        assert_eq!(stats.read(Metric::Mean), "0.5");
        assert_eq!(stats.read(Metric::Rms), "3.535534");
        assert_eq!(stats.read(Metric::StdDev), "3.5");
        assert_eq!(stats.delta(), "7");
        for at in [[15, 60], [40, 60], [0, 61]] {
            let stats = Stats::calculate(&data, at);
            assert!(stats.partial);
            assert_eq!(stats.delta(), "—");
        }
        let empty = Stats::calculate(&data, [10, 50]);
        assert_eq!(empty.read(Metric::Mean), "—");
        assert!(empty.coverage().contains("No finite samples"));
        let one = Stats::calculate(&data, [60, 60]);
        assert_eq!(one.valid, 1);
        assert_eq!(one.read(Metric::StdDev), "0");
        assert!(!one.partial);
    }

    #[test]
    fn unequal_rates_keep_the_interval_but_report_actual_sample_times() {
        let fast = counts(&[(0, 0), (10, 1), (20, 2), (30, 3), (40, 4), (50, 5), (60, 6)]);
        let slow = counts(&[(0, 2), (20, 5), (60, 18)]);
        let mut selection = Selection::start(
            focus(0),
            HashMap::from([(SignalId::Raw(0), fast), (SignalId::Raw(1), slow)]),
            Window { start: 0, span: 60 },
            Some(10),
        )
        .unwrap();
        selection.drag_to(50);
        selection.release();
        selection.select(focus(1));
        assert_eq!(selection.at, [10, 50]);
        let slow = selection.stats(SignalId::Raw(1)).unwrap();
        assert_eq!(slow.valid, 1);
        assert_eq!(slow.delta(), "16");
        assert_eq!(slow.ends.map(|v| v.unwrap().time_us), [0, 60]);
        assert_eq!(slow.middle.unwrap().time_us, 20);
        selection.select(focus(0));
        selection.press(30, 1);
        selection.drag_to(60);
        assert_eq!(selection.at, [20, 60]);
        selection.drag_to(0);
        assert_eq!(selection.at, [0, 40]);
        selection.release();
        selection.press(0, 1);
        selection.drag_to(48);
        assert_eq!(selection.at, [50, 40]);
        assert_eq!(selection.stats(SignalId::Raw(0)).unwrap().delta(), "-1");
        selection.step(true);
        assert_eq!(selection.at, [60, 40]);
    }

    #[test]
    fn signed_means_and_digital_measurements() {
        let data = raw([sample(0, Value::I32(-2)), sample(1, Value::I32(1))].into());
        let stats = Stats::calculate(&data, [0, 1]);
        assert_eq!(stats.read(Metric::Mean), "-0.5");
        assert_eq!(stats.read(Metric::Midrange), "-0.5");
        let data = raw([sample(0, Value::Bool(true)), sample(1, Value::Bool(false))].into());
        let stats = Stats::calculate(&data, [0, 1]);
        assert_eq!(stats.delta(), "-1");
        assert_eq!(stats.read(Metric::Mean), "0.5");
        assert_eq!(stats.read(Metric::Max), "true");
    }
}
