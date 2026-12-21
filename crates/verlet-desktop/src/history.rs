//! Read-only scalar views. Both histories keep their original immutable buffers.
use crate::model::Snapshot;
use std::{fmt, sync::Arc};
use verlet_core::{GapReason, Value, WatchEvent};
use verlet_desktop::derived::{AlignedSeries, Break, End, Match, Miss, Number, Observation};
use verlet_inspect::snapshot as api;

// Match indices address the immutable secondary buffers from the same
// evaluation, even after a new frame or a seek replaces the chart cache.
#[derive(Default)]
pub struct Calculated {
    pub series: AlignedSeries,
    pub inputs: indexmap::IndexMap<Arc<str>, Arc<[WatchEvent]>>,
}

#[derive(Clone)]
pub enum History {
    Raw(Snapshot),
    Derived(Arc<Calculated>),
}

impl PartialEq for History {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Raw(a), Self::Raw(b)) => Arc::ptr_eq(&a.events, &b.events),
            (Self::Derived(a), Self::Derived(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

fn miss_reason(reason: &Miss) -> &'static str {
    match reason {
        Miss::NoMatch => "No matching sample",
        Miss::Stale { .. } => "Stale input",
        Miss::Ambiguous => "Ambiguous timestamp",
        Miss::Incomplete => "Incomplete history",
        Miss::Ended(End::Stopped) => "Input stopped",
        Miss::Ended(End::Failed(_)) => "Input failed",
        Miss::Ended(_) => "Input ended",
        Miss::Invalid {
            cause: Break::Gap { .. },
            ..
        } => "Input gap",
        Miss::Invalid { .. } => "Invalid input",
    }
}

impl History {
    pub fn waiting(&self) -> Option<String> {
        let Self::Derived(data) = self else {
            return None;
        };
        let series = &data.series;
        if series.pending == 0 {
            return None;
        }
        let first = series.observations.len();
        let input = series
            .matches
            .iter()
            .find(|m| matches!(m.positions.get(first), Some(Match::Pending)))?;
        let mut label = format!("Waiting for {}", input.input);
        if let Some(last) = series.observations.last() {
            label.push_str(&format!(" · through {} µs", last.time_us));
        }
        Some(label)
    }

    pub fn matched_inputs(&self, time_us: u64) -> Vec<String> {
        let Self::Derived(data) = self else {
            return Vec::new();
        };
        let series = &data.series;
        if series.matches.is_empty() {
            return Vec::new();
        }
        let i = series.observations.partition_point(|o| o.time_us < time_us);
        if series
            .observations
            .get(i)
            .is_none_or(|o| o.time_us != time_us)
        {
            return Vec::new();
        }
        series
            .matches
            .iter()
            .map(|m| {
                let key = &m.input;
                match &m.positions[i] {
                    Match::Sample { index, age_us } => {
                        let sample = Event::from(&data.inputs[key][*index])
                            .sample()
                            .expect("matched sample");
                        format!(
                            "{key}  {} @ {} µs  ·  age {age_us} µs",
                            sample.value, sample.time_us
                        )
                    }
                    Match::Missing(reason) => format!("{key}  ·  {}", miss_reason(reason)),
                    Match::Pending => format!("Waiting for {key}"),
                }
            })
            .collect()
    }

    pub fn events(&self) -> Events<'_> {
        match self {
            Self::Raw(s) => Events::Raw(&s.events),
            Self::Derived(s) => Events::Derived(&s.series.observations, &s.series.break_before),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scalar {
    Integer(i128),
    Float(f64),
    Single(f32),
    Bool(bool),
}

impl Scalar {
    pub fn integer(self) -> Option<i128> {
        match self {
            Self::Integer(n) => Some(n),
            Self::Bool(b) => Some(i128::from(b)),
            _ => None,
        }
    }
    pub fn origin(self) -> i128 {
        match self {
            Self::Integer(n) if n.unsigned_abs() >= 1 << 53 => n,
            _ => 0,
        }
    }
    pub fn number(self, base: i128) -> Option<f64> {
        let n = match self {
            Self::Integer(n) => {
                return Some(if n >= base {
                    n.abs_diff(base) as f64
                } else {
                    -(base.abs_diff(n) as f64)
                });
            }
            Self::Float(n) => n,
            Self::Single(n) => f64::from(n),
            Self::Bool(b) => f64::from(b),
        };
        n.is_finite().then_some(n - base as f64)
    }
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(n) => n.fmt(f),
            Self::Float(n) => n.fmt(f),
            Self::Single(n) => n.fmt(f),
            Self::Bool(b) => b.fmt(f),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub time_us: u64,
    pub sequence: u64,
    pub value: Scalar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gap<'a> {
    Live(&'a GapReason),
    Captured { code: &'a str, reason: &'a str },
}

impl Gap<'_> {
    pub fn code(&self) -> &str {
        match self {
            Self::Live(reason) => reason.code(),
            Self::Captured { code, .. } => code,
        }
    }
}

impl fmt::Display for Gap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Live(reason) => reason.fmt(f),
            Self::Captured { reason, .. } => f.write_str(reason),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event<'a> {
    Sample(Sample),
    Gap {
        time_us: u64,
        count: u64,
        reason: Gap<'a>,
    },
    WarmingUp {
        time_us: u64,
    },
    Invalid {
        time_us: u64,
        reason: &'static str,
    },
}

impl Event<'_> {
    pub fn time(self) -> u64 {
        match self {
            Self::Sample(s) => s.time_us,
            Self::Gap { time_us, .. }
            | Self::WarmingUp { time_us }
            | Self::Invalid { time_us, .. } => time_us,
        }
    }
    pub fn sample(self) -> Option<Sample> {
        if let Self::Sample(s) = self {
            Some(s)
        } else {
            None
        }
    }
    pub fn finite(self) -> Option<Sample> {
        self.sample().filter(|s| s.value.number(0).is_some())
    }
}

impl<'a> From<&'a WatchEvent> for Event<'a> {
    fn from(event: &'a WatchEvent) -> Self {
        match event {
            WatchEvent::Gap {
                time_us,
                count,
                reason,
                ..
            } => Self::Gap {
                time_us: *time_us,
                count: *count,
                reason: Gap::Live(reason),
            },
            WatchEvent::Sample(s) => {
                let value = match s.value {
                    Value::F32(n) => Scalar::Single(n),
                    Value::Bool(b) => Scalar::Bool(b),
                    Value::I8(n) => Scalar::Integer(n.into()),
                    Value::I16(n) => Scalar::Integer(n.into()),
                    Value::I32(n) => Scalar::Integer(n.into()),
                    Value::U8(n) => Scalar::Integer(n.into()),
                    Value::U16(n) => Scalar::Integer(n.into()),
                    Value::U32(n) => Scalar::Integer(n.into()),
                    Value::U64(n) => Scalar::Integer(n.into()),
                    _ => {
                        return Self::Invalid {
                            time_us: s.time_us,
                            reason: "Expected a scalar",
                        };
                    }
                };
                Self::Sample(Sample {
                    time_us: s.time_us,
                    sequence: s.sequence,
                    value,
                })
            }
        }
    }
}

impl<'a> From<&'a Observation> for Event<'a> {
    fn from(event: &'a Observation) -> Self {
        let time_us = event.time_us;
        match &event.value {
            Ok(n) => Self::Sample(Sample {
                sequence: event.sequence,
                time_us,
                value: match n {
                    Number::Integer(n) => Scalar::Integer(*n),
                    Number::Float(n) => Scalar::Float(*n),
                },
            }),
            Err(Break::Gap { count, reason }) => Self::Gap {
                time_us,
                count: *count,
                reason: Gap::Live(reason),
            },
            Err(Break::Alignment { reason, .. }) => Self::Invalid {
                time_us,
                reason: miss_reason(reason),
            },
            Err(Break::WarmingUp) => Self::WarmingUp { time_us },
            Err(Break::NonFinite) => Self::Invalid {
                time_us,
                reason: "Non-finite result",
            },
            Err(Break::Overflow) => Self::Invalid {
                time_us,
                reason: "Integer overflow",
            },
        }
    }
}

impl<'a> From<&'a api::Observation> for Event<'a> {
    fn from(o: &'a api::Observation) -> Self {
        use api::Scalar as S;
        let time_us = o.time_us;
        match &o.event {
            api::Event::Sample { sequence, value } => Self::Sample(Sample {
                time_us,
                sequence: *sequence,
                value: match *value {
                    S::Bool(n) => Scalar::Bool(n),
                    S::U8(n) => Scalar::Integer(n.into()),
                    S::U16(n) => Scalar::Integer(n.into()),
                    S::U32(n) => Scalar::Integer(n.into()),
                    S::U64(n) => Scalar::Integer(n.into()),
                    S::I8(n) => Scalar::Integer(n.into()),
                    S::I16(n) => Scalar::Integer(n.into()),
                    S::I32(n) => Scalar::Integer(n.into()),
                    S::I128(n) => Scalar::Integer(n),
                    S::F32(n) => Scalar::Single(n),
                    S::F64(n) => Scalar::Float(n),
                },
            }),
            api::Event::Gap {
                count,
                code,
                reason,
            } => Self::Gap {
                time_us,
                count: *count,
                reason: Gap::Captured { code, reason },
            },
            api::Event::Invalid { .. } => Self::Invalid {
                time_us,
                reason: "Invalid captured value",
            },
            api::Event::WarmingUp => Self::WarmingUp { time_us },
        }
    }
}

#[derive(Clone, Copy)]
pub enum Events<'a> {
    Captured(&'a [api::Observation]),
    Raw(&'a [WatchEvent]),
    Derived(&'a [Observation], &'a [bool]),
}

impl<'a> Events<'a> {
    pub fn break_before(self, i: usize) -> bool {
        matches!(self, Self::Derived(_, cuts) if cuts[i])
            || matches!(self, Self::Captured(v) if v[i].break_before)
    }

    pub fn len(self) -> usize {
        match self {
            Self::Raw(v) => v.len(),
            Self::Captured(v) => v.len(),
            Self::Derived(v, _) => v.len(),
        }
    }
    pub fn get(self, i: usize) -> Option<Event<'a>> {
        match self {
            Self::Raw(v) => v.get(i).map(Event::from),
            Self::Captured(v) => v.get(i).map(Event::from),
            Self::Derived(v, _) => v.get(i).map(Event::from),
        }
    }
    pub fn iter(self) -> impl DoubleEndedIterator<Item = Event<'a>> + ExactSizeIterator {
        (0..self.len()).map(move |i| self.get(i).expect("event in range"))
    }
    pub fn partition(self, predicate: impl Fn(u64) -> bool) -> usize {
        match self {
            Self::Raw(v) => v.partition_point(|e| predicate(crate::reader::time(e))),
            Self::Captured(v) => v.partition_point(|o| predicate(o.time_us)),
            Self::Derived(v, _) => v.partition_point(|o| predicate(o.time_us)),
        }
    }
    pub fn slice(self, range: std::ops::Range<usize>) -> Self {
        match self {
            Self::Raw(v) => Self::Raw(&v[range]),
            Self::Captured(v) => Self::Captured(&v[range]),
            Self::Derived(v, cuts) => Self::Derived(&v[range.clone()], &cuts[range]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::analyze,
        charts::Side,
        measure::{Metric, Stats},
        plot::{Plot, Series, Window},
    };

    fn derived(values: impl IntoIterator<Item = Result<Number, Break>>) -> History {
        let observations: Arc<[_]> = values
            .into_iter()
            .enumerate()
            .map(|(i, value)| Observation {
                sequence: i as u64,
                time_us: i as u64 * 1000,
                value,
            })
            .collect();
        History::Derived(Arc::new(Calculated {
            series: AlignedSeries {
                break_before: vec![false; observations.len()].into(),
                observations,
                ..Default::default()
            },
            ..Default::default()
        }))
    }

    #[test]
    fn calculated_integers_keep_exact_extrema_and_fractional_means() {
        let x = i128::MAX;
        let high = derived([Ok(Number::Integer(x - 1)), Ok(Number::Integer(x))]);
        let stats = Stats::calculate(&high, [0, 1000]);
        assert_eq!(stats.read(Metric::Mean), format!("{}.5", x - 1));
        assert_eq!(stats.delta(), "1");
        let plot = Plot::new(
            vec![Series {
                data: high,
                ink: [1.; 4],
                side: Side::Left,
                step: false,
            }],
            Window {
                start: 0,
                span: 1000,
            },
            [0.; 4],
            [0.; 4],
            None,
        );
        assert_eq!(plot.left.base, x - 1);
        assert!(plot.left.high > 1.);
        let full = derived([
            Ok(Number::Integer(i128::MIN)),
            Ok(Number::Integer(i128::MAX)),
        ]);
        let stats = Stats::calculate(&full, [0, 1000]);
        assert_eq!(stats.read(Metric::PeakToPeak), u128::MAX.to_string());
        assert_eq!(stats.read(Metric::Midrange), "-0.5");
        assert_eq!(stats.read(Metric::Mean), "-0.5");
    }

    #[test]
    fn derived_spectrum_preserves_f64_and_rejects_warm_up_and_loss() {
        let signal = derived(
            [
                Err(Break::Gap {
                    count: 2,
                    reason: Arc::new(GapReason::LatePoll),
                }),
                Err(Break::WarmingUp),
            ]
            .into_iter()
            .chain((0..100).map(|i| {
                Ok(Number::Float(
                    1e9 + (std::f64::consts::TAU * i as f64 / 10.).sin(),
                ))
            })),
        );
        let stats = Stats::calculate(&signal, [0, 101_000]);
        assert_eq!((stats.missing, stats.invalid, stats.warming), (2, 0, 1));
        assert!(
            analyze(signal.events(), 0, &Default::default())
                .spectrum
                .is_err()
        );
        let clean = analyze(signal.events().slice(2..102), 2000, &Default::default());
        let spectrum = clean.spectrum.unwrap();
        assert_eq!(spectrum.spacing * spectrum.peaks[0].bin as f64, 100.);
        assert!(clean.timing.unwrap().periods.unwrap().stable());
    }
}
