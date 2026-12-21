//! All cursor times are source microseconds. Measurements use the retained
//! observations, independent of viewport size, plotted coordinates and reduction.
use crate::{
    charts::{ChartId, SignalId},
    history::{Event, Events, History, Sample, Scalar},
    plot::{Window, nearest, visible},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::HashMap};
use verlet_core::ClockSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Min,
    Max,
    Mean,
    PeakToPeak,
    Rms,
    StdDev,
    Midrange,
    Count,
}

impl Metric {
    pub const ALL: [Self; 8] = [
        Self::Min,
        Self::Max,
        Self::Mean,
        Self::PeakToPeak,
        Self::Rms,
        Self::StdDev,
        Self::Midrange,
        Self::Count,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Min => "Min",
            Self::Max => "Max",
            Self::Mean => "Mean",
            Self::PeakToPeak => "P–P",
            Self::Rms => "RMS",
            Self::StdDev => "Std dev",
            Self::Midrange => "Midrange",
            Self::Count => "Count",
        }
    }
}

/// Short labels for the chart. Keep integer counters exact, even above 2^53.
pub fn compact(value: Scalar) -> String {
    match value {
        Scalar::Float(n) => decimal(n),
        _ => value.to_string(),
    }
}

pub fn decimal(n: f64) -> String {
    if n.abs() >= 1e10 || (n != 0. && n.abs() < 1e-5) {
        return format!("{n:.6e}");
    }
    format!("{n:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

// Split each term before summing. Even a full window of i128::MAX values
// has an average that fits, but its sum and scaled numerator may not.
fn average(values: impl Iterator<Item = i128>, count: i128) -> String {
    let (mut whole, mut rem) = (0i128, 0i128);
    for n in values {
        whole += n / count;
        rem += n % count;
    }
    whole += rem / count;
    rem %= count;
    if whole > 0 && rem < 0 {
        whole -= 1;
        rem += count;
    }
    if whole < 0 && rem > 0 {
        whole += 1;
        rem -= count;
    }
    let sign = if whole < 0 || rem < 0 { "-" } else { "" };
    let fraction = (rem.abs() * 1_000_000 + count / 2) / count;
    format!("{sign}{}.{fraction:06}", whole.unsigned_abs())
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

fn difference(b: &Sample, a: &Sample) -> String {
    match (b.value.integer(), a.value.integer()) {
        (Some(y), Some(x)) => format!("{}{}", if y < x { "-" } else { "" }, y.abs_diff(x)),
        _ => decimal(b.value.number(0).unwrap() - a.value.number(0).unwrap()),
    }
}

#[derive(Clone, Default)]
pub struct Stats {
    pub ends: [Option<Sample>; 2],
    pub middle: Option<Sample>,
    pub min: Option<Sample>,
    pub max: Option<Sample>,
    pub valid: usize,
    pub missing: u64,
    pub invalid: usize,
    pub warming: usize,
    pub partial: bool,
    integer_mean: Option<String>,
    mean: f64,
    rms: f64,
    deviation: f64,
}

impl Stats {
    pub fn calculate(data: &History, at: [u64; 2]) -> Self {
        let start = at[0].min(at[1]);
        let selected = visible(
            data,
            Window {
                start,
                span: at[0].abs_diff(at[1]),
            },
        );
        Self::from_events(data.events(), selected, at)
    }

    pub fn captured(events: Events<'_>, at: [u64; 2]) -> Self {
        Self::from_events(events, events, at)
    }

    fn from_events(events: Events<'_>, selected: Events<'_>, at: [u64; 2]) -> Self {
        let start = at[0].min(at[1]);
        let end = at[0].max(at[1]);
        let sample = |t| nearest(events, t).and_then(Event::finite);
        let mut stats = Self {
            ends: at.map(sample),
            middle: sample(start + (end - start) / 2),
            ..Self::default()
        };
        let mut low: Option<Sample> = None;
        let mut high: Option<Sample> = None;
        let mut origin = None;
        let mut squares = 0.;
        let mut m2 = 0.;
        let mut center = 0.;
        for event in selected.iter() {
            let Some(s) = event.finite() else {
                match event {
                    Event::Gap { count, .. } => stats.missing = stats.missing.saturating_add(count),
                    Event::WarmingUp { .. } => stats.warming += 1,
                    _ => stats.invalid += 1,
                }
                continue;
            };
            let raw = s.value.number(0).unwrap();
            let n = s.value.integer();
            let less = |other: &Sample| match (n, other.value.integer()) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => raw.partial_cmp(&other.value.number(0).unwrap()).unwrap(),
            };
            if low.is_none_or(|prev| less(&prev).is_lt()) {
                low = Some(s)
            }
            if high.is_none_or(|prev| less(&prev).is_gt()) {
                high = Some(s)
            }
            stats.valid += 1;
            squares += raw * raw;
            // Shift before conversion so counters above 2^53 retain their spread.
            let x = if let Some(i) = n {
                s.value.number(*origin.get_or_insert(i)).unwrap()
            } else {
                raw
            };
            let delta = x - center;
            center += delta / stats.valid as f64;
            m2 += delta * (x - center);
        }
        stats.min = low;
        stats.max = high;
        stats.partial = (1..selected.len()).any(|i| selected.break_before(i))
            || stats.missing != 0
            || stats.warming != 0
            || stats.invalid != 0
            || stats.ends.iter().any(Option::is_none);
        if stats.valid > 0 {
            if low.is_some_and(|s| s.value.integer().is_some()) {
                stats.integer_mean = Some(average(
                    selected
                        .iter()
                        .filter_map(Event::finite)
                        .filter_map(|s| s.value.integer()),
                    stats.valid as i128,
                ));
            }
            stats.mean = center;
            stats.rms = (squares / stats.valid as f64).sqrt();
            stats.deviation = (m2.max(0.) / stats.valid as f64).sqrt();
        }
        stats
    }

    pub fn delta(&self) -> String {
        match &self.ends {
            [Some(a), Some(b)] => difference(b, a),
            _ => "—".into(),
        }
    }

    pub fn coverage(&self) -> String {
        let mut text = if self.valid == 0 {
            "No finite samples".into()
        } else {
            format!("{} samples", self.valid)
        };
        if self.partial {
            text.push_str(" · partial");
        }
        if self.missing > 0 {
            text.push_str(&format!(" · {} missing", self.missing));
        }
        if self.warming > 0 {
            text.push_str(&format!(" · {} warming up", self.warming));
        }
        if self.invalid > 0 {
            text.push_str(&format!(" · {} invalid", self.invalid));
        }
        text
    }

    pub fn midrange(&self, base: i128) -> Option<f64> {
        let lo = self.min.as_ref()?.value.number(base)?;
        let hi = self.max.as_ref()?.value.number(base)?;
        Some(lo * 0.5 + hi * 0.5)
    }

    pub fn read(&self, metric: Metric) -> String {
        if metric == Metric::Count {
            return self.valid.to_string();
        }
        let (Some(lo), Some(hi)) = (&self.min, &self.max) else {
            return "—".into();
        };
        match metric {
            Metric::Min => compact(lo.value),
            Metric::Max => compact(hi.value),
            Metric::PeakToPeak => difference(hi, lo),
            Metric::Mean => self
                .integer_mean
                .clone()
                .unwrap_or_else(|| decimal(self.mean)),
            Metric::Rms => decimal(self.rms),
            Metric::StdDev => decimal(self.deviation),
            Metric::Midrange => match (lo.value.integer(), hi.value.integer()) {
                (Some(x), Some(y)) => average([x, y].into_iter(), 2),
                _ => decimal(self.midrange(0).unwrap()),
            },
            Metric::Count => unreachable!(),
        }
    }
}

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

fn snap(events: Events<'_>, us: u64) -> Option<u64> {
    let idx = events.partition(|t| t < us);
    let left = events.slice(0..idx).iter().rev().find_map(Event::finite);
    let right = events
        .slice(idx..events.len())
        .iter()
        .find_map(Event::finite);
    [left, right]
        .into_iter()
        .flatten()
        .map(|s| s.time_us)
        .min_by_key(|t| t.abs_diff(us))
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
            assert!((stats.deviation - 2.31516738).abs() < 1e-6);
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
        assert_eq!(average([-1, -1, 0].into_iter(), 3), "-0.666667");
        let data = raw([sample(0, Value::Bool(true)), sample(1, Value::Bool(false))].into());
        let stats = Stats::calculate(&data, [0, 1]);
        assert_eq!(stats.delta(), "-1");
        assert_eq!(stats.read(Metric::Mean), "0.5");
        assert_eq!(stats.read(Metric::Max), "true");
    }
}
