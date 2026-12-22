//! Statistics between two cursors. All cursor times are source microseconds.
//! Measurements use the retained observations, independent of viewport size,
//! plotted coordinates and reduction.
use crate::{
    history::{Event, Events, History, Sample, Scalar},
    plot::{Window, nearest, visible},
};
use serde::{Deserialize, Serialize};

mod selection;
pub use selection::{Annotation, Focus, Marker, Note, Selection};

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

/// The time of the finite sample nearest to `us`.
pub fn snap(events: Events<'_>, us: u64) -> Option<u64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_means_round_to_six_places_toward_the_nearest() {
        assert_eq!(average([-1, -1, 0].into_iter(), 3), "-0.666667");
        assert_eq!(
            average([i128::MAX, i128::MAX - 1].into_iter(), 2),
            format!("{}.5", i128::MAX - 1)
        );
    }
}
