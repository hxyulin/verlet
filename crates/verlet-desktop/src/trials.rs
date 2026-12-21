//! Step trials cut from immutable windows on one source clock.
//!
//! The target marks each trial with a counter and reports the gains that
//! computed its first tick. Extraction never reads host time, writes or a
//! journal. A trial is usable only when both of its boundaries and every
//! sample between them were observed.
use verlet_core::{Value, WatchEvent};

#[cfg(test)]
mod tests;

/// Scalar histories of fields from one subscription, each in source order.
/// Samples of one parent observation share a timestamp.
#[derive(Clone, Copy, Debug)]
pub struct Columns<'a> {
    /// The measured value.
    pub response: &'a [WatchEvent],
    /// The level the response should reach.
    pub command: &'a [WatchEvent],
    /// An unsigned counter that changes by one at each trial start.
    pub marker: &'a [WatchEvent],
    /// The gains that computed the trial's first tick.
    pub gains: &'a [&'a [WatchEvent]],
    /// True from the first tick that another set of gains computed.
    pub changed: &'a [WatchEvent],
}

/// Why a trial can or cannot be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Both boundaries were observed and nothing between them is missing.
    Complete,
    /// The start was observed and no later trial has begun.
    Running,
    /// The window begins after the trial started.
    Partial,
    /// An observation is missing, invalid or out of order.
    Interrupted,
    /// The target changed gains at or before a sampled tick.
    Mixed,
    /// The command moved after the trial started.
    Retargeted,
}

/// One response sample, relative to the first sample of its trial.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Microseconds on the source clock since the trial's first sample.
    pub offset_us: u64,
    /// The finite response value.
    pub value: f64,
}

/// The samples that share one marker value.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    /// The marker value.
    pub marker: u64,
    /// Source time of the first sample with this marker.
    pub start_us: u64,
    /// The true start lies at most this long before `start_us`. Absent when
    /// the last sample of the previous trial was not observed.
    pub uncertainty_us: Option<u64>,
    /// The command at the first sample.
    pub command: f64,
    /// The reported initial gains, in column order.
    pub gains: Vec<f64>,
    /// At least one sample, in source order.
    pub points: Vec<Point>,
    /// Whether the trial can be compared.
    pub state: State,
}

fn time(event: &WatchEvent) -> u64 {
    match event {
        WatchEvent::Sample(s) => s.time_us,
        WatchEvent::Gap { time_us, .. } => *time_us,
    }
}

/// The companion sample of the same parent observation.
fn at(events: &[WatchEvent], us: u64, previous: Option<u64>) -> Option<&Value> {
    let index = events.partition_point(|e| time(e) < us);
    let WatchEvent::Sample(sample) = events.get(index)? else {
        return None;
    };
    if sample.time_us != us || events.get(index + 1).is_some_and(|e| time(e) == us) {
        return None;
    }
    // Readers can join a subscription at different positions. Check each
    // sequence against its own predecessor, not the response sequence.
    if let Some(previous) = previous {
        let WatchEvent::Sample(prior) = events.get(index.checked_sub(1)?)? else {
            return None;
        };
        if prior.time_us != previous || prior.sequence.checked_add(1) != Some(sample.sequence) {
            return None;
        }
    }
    Some(&sample.value)
}

fn number(value: &Value) -> Option<f64> {
    let n = match *value {
        Value::F32(n) => f64::from(n),
        Value::U8(n) => f64::from(n),
        Value::U16(n) => f64::from(n),
        Value::U32(n) => f64::from(n),
        Value::I8(n) => f64::from(n),
        Value::I16(n) => f64::from(n),
        Value::I32(n) => f64::from(n),
        Value::Bool(b) => f64::from(u8::from(b)),
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn count(value: &Value) -> Option<u64> {
    match *value {
        Value::U8(n) => Some(n.into()),
        Value::U16(n) => Some(n.into()),
        Value::U32(n) => Some(n.into()),
        Value::U64(n) => Some(n),
        Value::Bool(b) => Some(b.into()),
        _ => None,
    }
}

fn next_marker(value: &Value) -> Option<u64> {
    match *value {
        Value::U8(n) => Some(n.wrapping_add(1).into()),
        Value::U16(n) => Some(n.wrapping_add(1).into()),
        Value::U32(n) => Some(n.wrapping_add(1).into()),
        Value::U64(n) => Some(n.wrapping_add(1)),
        _ => None,
    }
}

struct Frame {
    time_us: u64,
    sequence: u64,
    value: f64,
    command: f64,
    marker: u64,
    next_marker: u64,
    changed: bool,
}

struct Open {
    trial: Trial,
    interrupted: bool,
    mixed: bool,
    retargeted: bool,
    ended: bool,
}

/// Cuts the window into trials, oldest first. The last one may be running.
///
/// Only the range that every column covers is used. Excluded trials stay in
/// the result with their reason, so a caller can show what was skipped.
pub fn extract(columns: &Columns<'_>) -> Vec<Trial> {
    let all = || {
        [
            columns.response,
            columns.command,
            columns.marker,
            columns.changed,
        ]
        .into_iter()
        .chain(columns.gains.iter().copied())
    };
    // Join only the range that every column still retains.
    let (mut first, mut last) = (0, u64::MAX);
    for column in all() {
        let (Some(a), Some(b)) = (column.first(), column.last()) else {
            return Vec::new();
        };
        first = first.max(time(a));
        last = last.min(time(b));
    }
    let mut open: Vec<Open> = Vec::new();
    let mut previous: Option<Frame> = None;
    let mut gains = Vec::with_capacity(columns.gains.len());
    for event in columns.response {
        let us = time(event);
        if us < first {
            continue;
        }
        if us > last {
            break;
        }
        let frame = match event {
            WatchEvent::Sample(sample) => (|| {
                let prior_us = previous.as_ref().map(|p| p.time_us);
                gains.clear();
                for column in columns.gains {
                    gains.push(number(at(column, us, prior_us)?)?);
                }
                let marker = at(columns.marker, us, prior_us)?;
                Some(Frame {
                    time_us: us,
                    sequence: sample.sequence,
                    value: number(&sample.value)?,
                    command: number(at(columns.command, us, prior_us)?)?,
                    marker: count(marker)?,
                    next_marker: next_marker(marker)?,
                    changed: match at(columns.changed, us, prior_us)? {
                        Value::Bool(b) => *b,
                        other => count(other)? != 0,
                    },
                })
            })(),
            WatchEvent::Gap { .. } => None,
        };
        let prior = previous.take().filter(|p| {
            frame
                .as_ref()
                .is_some_and(|f| p.sequence.checked_add(1) == Some(f.sequence) && p.time_us < us)
        });
        let Some(frame) = frame else {
            if let Some(current) = open.last_mut() {
                current.interrupted = true;
            }
            continue;
        };
        match open.last_mut() {
            Some(current) if current.trial.marker == frame.marker => {
                current.interrupted |= prior.is_none();
                current.mixed |= frame.changed || !same(&current.trial.gains, &gains);
                current.retargeted |= current.trial.command.to_bits() != frame.command.to_bits();
                current.trial.points.push(Point {
                    offset_us: us - current.trial.start_us,
                    value: frame.value,
                });
            }
            current => {
                let stepped = prior
                    .as_ref()
                    .filter(|p| p.next_marker == frame.marker)
                    .map(|p| us - p.time_us);
                if let Some(current) = current {
                    current.ended = stepped.is_some();
                    current.interrupted |= prior.is_none();
                }
                open.push(Open {
                    trial: Trial {
                        marker: frame.marker,
                        start_us: us,
                        uncertainty_us: stepped,
                        command: frame.command,
                        gains: gains.clone(),
                        points: vec![Point {
                            offset_us: 0,
                            value: frame.value,
                        }],
                        state: State::Running,
                    },
                    interrupted: false,
                    mixed: frame.changed,
                    retargeted: false,
                    ended: false,
                });
            }
        }
        previous = Some(frame);
    }
    let running = open.len().saturating_sub(1);
    open.into_iter()
        .enumerate()
        .map(|(index, o)| {
            let mut trial = o.trial;
            trial.state = if o.mixed {
                State::Mixed
            } else if o.retargeted {
                State::Retargeted
            } else if o.interrupted {
                State::Interrupted
            } else if trial.uncertainty_us.is_none() {
                State::Partial
            } else if o.ended {
                State::Complete
            } else if index == running {
                State::Running
            } else {
                // The marker skipped a value without losing a sample.
                State::Interrupted
            };
            trial
        })
        .collect()
}

fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

/// Step measurements over one window. A value that the samples cannot
/// support is absent. Nothing is extrapolated past the last sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Time from 10% to 90% of the step, between interpolated crossings.
    pub rise_us: Option<f64>,
    /// Excursion past the command, as a percentage of the step.
    pub overshoot_percent: Option<f64>,
    /// The first extreme sample in the step direction.
    pub peak: Option<Point>,
    /// Offset of the first sample from which every sample stays within 2% of
    /// the step around the command. The last tenth of the samples must qualify.
    pub settling_us: Option<u64>,
    /// The command minus the mean of the last tenth of the samples, once settled.
    pub steady_error: Option<f64>,
    /// Root mean square of the command minus the response, one weight per sample.
    pub rms_error: f64,
    /// Trapezoidal integral of the absolute error, in value units times seconds.
    pub absolute_error: f64,
}

/// Fraction of the step that counts as settled.
const BAND: f64 = 0.02;

impl Trial {
    /// Offset of the last sample.
    pub fn duration_us(&self) -> u64 {
        self.points.last().map_or(0, |p| p.offset_us)
    }

    fn interval_us(&self) -> u64 {
        self.duration_us() / (self.points.len().max(2) as u64 - 1)
    }

    /// The longest window both trials cover. The flag is false when their
    /// lengths differ by more than one sample interval.
    pub fn shared_window(&self, other: &Self) -> (u64, bool) {
        let (a, b) = (self.duration_us(), other.duration_us());
        (
            a.min(b),
            a.abs_diff(b) <= self.interval_us().max(other.interval_us()),
        )
    }

    /// Measures the samples up to and including `window_us`.
    pub fn metrics(&self, window_us: u64) -> Metrics {
        let end = self.points.partition_point(|p| p.offset_us <= window_us);
        let points = &self.points[..end.max(1)];
        let error = |p: &Point| self.command - p.value;
        let squares: f64 = points.iter().map(|p| error(p).powi(2)).sum();
        let absolute_error = points
            .windows(2)
            .map(|w| {
                (error(&w[0]).abs() + error(&w[1]).abs()) / 2.
                    * (w[1].offset_us - w[0].offset_us) as f64
                    / 1e6
            })
            .sum();
        let mut metrics = Metrics {
            rise_us: None,
            overshoot_percent: None,
            peak: None,
            settling_us: None,
            steady_error: None,
            rms_error: (squares / points.len() as f64).sqrt(),
            absolute_error,
        };
        let step = self.command - points[0].value;
        if step == 0. {
            return metrics;
        }
        // Zero at the first sample and one at the command, for either direction.
        let progress = |p: &Point| (p.value - points[0].value) / step;
        let crossing = |level: f64| {
            let index = points.iter().position(|p| progress(p) >= level)?;
            let (before, after) = (&points[index.checked_sub(1)?], &points[index]);
            let (a, b) = (progress(before), progress(after));
            Some(
                before.offset_us as f64
                    + (level - a) / (b - a) * (after.offset_us - before.offset_us) as f64,
            )
        };
        metrics.rise_us = crossing(0.1)
            .zip(crossing(0.9))
            .map(|(low, high)| high - low);
        let peak = points.iter().fold(&points[0], |best, p| {
            if progress(p) > progress(best) {
                p
            } else {
                best
            }
        });
        metrics.peak = Some(*peak);
        metrics.overshoot_percent = Some((progress(peak) - 1.).max(0.) * 100.);
        // Crossing the band on the way to a peak is not settling. The last
        // tenth of the samples must all lie inside it.
        let tail = &points[points.len() - (points.len() / 10).max(1)..];
        let first_inside = points
            .iter()
            .rposition(|p| (progress(p) - 1.).abs() > BAND)
            .map_or(0, |index| index + 1);
        if first_inside <= points.len() - tail.len() {
            metrics.settling_us = Some(points[first_inside].offset_us);
            metrics.steady_error =
                Some(self.command - tail.iter().map(|p| p.value).sum::<f64>() / tail.len() as f64);
        }
        metrics
    }
}
