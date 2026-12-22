//! Two step responses cut from completed recordings and measured the same way.
//!
//! Everything here reads the immutable recording index. Playback position,
//! speed, zoom and plot reduction never reach it, and nothing is sent to a
//! target. A run is anchored either at a command edge or at the first sample
//! of a marked trial. Both paths end in the same [`Trial::metrics`].
mod actions;
pub mod manifest;
#[cfg(test)]
mod tests;

pub use actions::{Experiment, Place, Slot, View};

use crate::{
    acquire::Span,
    history::Event,
    media::Playback,
    scope::micros,
    trigger::{Bound, Detector, Edge, Slope},
};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};
use verlet_core::{
    BindingId, CapabilityId, ClockSource, ScalarType, Selector, Type, Unit, WatchEvent,
};
use verlet_desktop::{
    HISTORY_LIMIT, HISTORY_US,
    trials::{Columns, Metrics, Point, State, Trial, extract, number},
};
use verlet_recording::{ChangeKind, Outcome, Recording};

/// Version of the measurement rules. A manifest names the one that made it.
pub const MEASUREMENT: u32 = 1;

/// A signal declaration. It names the same signal in every recording of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub id: CapabilityId,
    /// Ordered path from the capability's value to the scalar.
    pub selection: Vec<Selector>,
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)?;
        for step in &self.selection {
            if matches!(step, Selector::Field(_)) {
                f.write_str(".")?;
            }
            write!(f, "{step}")?;
        }
        Ok(())
    }
}

/// One scalar field of a recorded stream.
pub struct Channel {
    /// Index of the recorded stream, which is also its MCAP channel order.
    pub stream: usize,
    pub name: String,
    /// Path inside the stream's recorded value.
    selection: Vec<Selector>,
    pub ty: Option<ScalarType>,
    pub unit: Option<Unit>,
}

/// How one channel was recorded. Two runs compare only when these agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub ty: ScalarType,
    pub unit: Option<Unit>,
    pub binding: BindingId,
    pub rate_hz: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub clock: ClockSource,
    pub response: Declared,
    pub command: Declared,
}

/// A completed recording and the SHA-256 of its file.
pub struct Source {
    pub path: PathBuf,
    pub name: String,
    pub sha256: String,
    pub recording: Arc<Recording>,
    /// Event positions of each stream, in recording order.
    index: Arc<[Vec<usize>]>,
    pub channels: Vec<Channel>,
}

/// Fields of the PI demo's trial evidence, found beside the response.
pub struct TrialFields {
    pub command: usize,
    pub marker: usize,
    /// Gain names without the `trial_` prefix.
    pub gains: Vec<(String, usize)>,
    pub changed: usize,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, String> {
        Ok(Self::new(&Playback::open(path)?))
    }

    /// Shares the index of an open replay tab. Channels keep its track order.
    pub fn new(file: &Playback) -> Self {
        let channels = file
            .tracks
            .iter()
            .map(|t| Channel {
                stream: t.stream,
                name: t.name.clone(),
                selection: t.selection.clone(),
                ty: match t.descriptor.ty {
                    Type::Scalar(ty) => Some(ty),
                    _ => None,
                },
                unit: t.descriptor.unit.clone(),
            })
            .collect();
        Self {
            path: file.path.clone(),
            name: file.name.clone(),
            sha256: file.sha256.clone(),
            recording: file.recording.clone(),
            index: file.by_stream.clone(),
            channels,
        }
    }

    pub fn key(&self, channel: usize) -> Key {
        let c = &self.channels[channel];
        let stream = &self.recording.streams()[c.stream];
        Key {
            id: stream.id.clone(),
            selection: stream
                .selection
                .iter()
                .chain(&c.selection)
                .cloned()
                .collect(),
        }
    }

    pub fn find(&self, key: &Key) -> Option<usize> {
        (0..self.channels.len()).find(|&c| self.key(c) == *key)
    }

    /// A finite `f32` or an integer through 32 bits.
    pub fn measurable(&self, channel: usize) -> bool {
        use ScalarType::*;
        matches!(
            self.channels[channel].ty,
            Some(F32 | U8 | U16 | U32 | I8 | I16 | I32)
        )
    }

    pub fn declared(&self, channel: usize) -> Option<Declared> {
        let c = &self.channels[channel];
        let stream = &self.recording.streams()[c.stream];
        Some(Declared {
            ty: c.ty?,
            unit: c.unit.clone(),
            binding: stream.binding.clone(),
            rate_hz: stream.rate_hz,
        })
    }

    pub fn clock(&self, channel: usize) -> ClockSource {
        self.recording.streams()[self.channels[channel].stream].clock
    }

    /// Every observation of a channel, projected from its recorded parent.
    fn events(&self, channel: usize) -> Vec<WatchEvent> {
        let c = &self.channels[channel];
        let all = self.recording.seek(0);
        self.index[c.stream]
            .iter()
            .map(|&i| {
                all[i]
                    .observation
                    .select(&c.selection)
                    .expect("track selection validated against the recording")
            })
            .collect()
    }

    /// Fields of the response's parent that were recorded with the same
    /// binding, clock and rate, by name.
    fn siblings(&self, response: usize) -> Vec<(String, usize)> {
        let key = self.key(response);
        let Some((Selector::Field(_), parent)) = key.selection.split_last() else {
            return Vec::new();
        };
        let streams = self.recording.streams();
        let own = &streams[self.channels[response].stream];
        (0..self.channels.len())
            .filter_map(|c| {
                let stream = &streams[self.channels[c].stream];
                if stream.id != key.id
                    || stream.binding != own.binding
                    || stream.clock != own.clock
                    || stream.rate_hz != own.rate_hz
                {
                    return None;
                }
                match self.key(c).selection.split_last() {
                    Some((Selector::Field(name), rest)) if rest == parent => {
                        Some((name.to_string(), c))
                    }
                    _ => None,
                }
            })
            .collect()
    }

    fn sibling(&self, response: usize, name: &str) -> Option<usize> {
        let found = self.siblings(response).into_iter().find(|(n, _)| n == name);
        found.map(|(_, channel)| channel)
    }

    /// The trial counter, command, initial gains and change flag that the PI
    /// demo publishes beside its response, as fields of one parent.
    pub fn trial_fields(&self, response: usize) -> Option<TrialFields> {
        let siblings = self.siblings(response);
        let field = |name: &str| siblings.iter().find(|(n, _)| n == name).map(|(_, c)| *c);
        Some(TrialFields {
            command: field("command")?,
            marker: field("trial")?,
            gains: siblings
                .iter()
                .filter_map(|(name, c)| Some((name.strip_prefix("trial_")?.to_owned(), *c)))
                .collect(),
            changed: field("gains_changed")?,
        })
    }

    /// The build and boot that the recorder verified for a channel, if any.
    fn identity(&self, channel: usize) -> [Option<String>; 2] {
        let stream = &self.recording.streams()[self.channels[channel].stream];
        let artifact = stream
            .origin_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .map(|origin| origin["artifact"].clone())
            .filter(|artifact| artifact["match"] == "verified");
        ["build_id", "boot_id"].map(|field| {
            artifact
                .as_ref()
                .and_then(|a| a[field].as_str())
                .map(str::to_owned)
        })
    }
}

/// The edge on the command that marks zero and the window around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeSettings {
    pub slope: Slope,
    pub level: Bound,
    pub hysteresis: Bound,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    /// Zero is the source time of the command sample that fired the edge.
    Edge(EdgeSettings),
    /// Zero is the first sample of a trial that the target marked.
    Trial,
}

/// What the operator entered. It is checked when applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub trial: bool,
    pub slope: Slope,
    /// Level, hysteresis, then the time before and after in milliseconds.
    pub fields: [String; 4],
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            trial: false,
            slope: Slope::Rising,
            fields: [String::new(), String::new(), "200".into(), "1500".into()],
        }
    }
}

impl Draft {
    pub fn method(&self) -> Result<Method, String> {
        if self.trial {
            return Ok(Method::Trial);
        }
        let [level, hysteresis, before, after] = &self.fields;
        let level = Bound::parse(level).ok_or("Enter the command level that marks the step.")?;
        let hysteresis = if hysteresis.trim().is_empty() {
            Bound::Integer(0)
        } else {
            Bound::parse(hysteresis).ok_or("Enter a finite hysteresis or leave it blank.")?
        };
        Edge::new(self.slope, level, hysteresis)?;
        let span = Span::new(micros(before)?, micros(after)?)?;
        if span.post_us == 0 {
            return Err("Enter a time after the step.".into());
        }
        Ok(Method::Edge(EdgeSettings {
            slope: self.slope,
            level,
            hysteresis,
            span,
        }))
    }

    /// The form that produces these settings again.
    pub fn of(method: &Method) -> Self {
        let Method::Edge(edge) = method else {
            return Self {
                trial: true,
                ..Self::default()
            };
        };
        let bound = |b: Bound| match b {
            Bound::Integer(n) => n.to_string(),
            Bound::Float(n) => format!("{n:?}"),
        };
        let ms = |us: u64| (us as f64 / 1000.).to_string();
        Self {
            trial: false,
            slope: edge.slope,
            fields: [
                bound(edge.level),
                bound(edge.hysteresis),
                ms(edge.span.pre_us),
                ms(edge.span.post_us),
            ],
        }
    }
}

/// The signals a comparison reads. A marked trial finds its own command.
#[derive(Clone, Debug, PartialEq)]
pub struct Roles {
    pub response: Key,
    pub command: Option<Key>,
}

/// One place where a run can start, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// Zero on the source clock.
    pub time_us: u64,
    /// Sequence of the anchor sample on its channel.
    pub sequence: u64,
    /// The step happened at most this long before `time_us`.
    pub uncertainty_us: Option<u64>,
    /// The trial counter. It can repeat after a wrap, so it never identifies a step.
    pub marker: Option<u64>,
    /// Why the step cannot be measured. It names the stream and the time.
    pub excluded: Option<String>,
}

/// The steps of one recording under one mapping and method.
pub struct Scan {
    pub source: Arc<Source>,
    pub facts: Facts,
    pub steps: Vec<Step>,
    /// Stream index of the channel whose sequence identifies a step.
    pub anchor_stream: usize,
    /// Channels in column order, each with its saved role.
    pub roles: Vec<(&'static str, usize)>,
    method: Method,
    /// Response, command, then the trial evidence.
    columns: Vec<Vec<WatchEvent>>,
    /// Command index of each edge, or the trial of each step.
    edges: Vec<usize>,
    trials: Vec<Trial>,
    gains: Vec<String>,
}

/// One step with the samples that measure and draw it.
#[derive(Clone)]
pub struct Run {
    pub step: Step,
    /// Samples from zero through the end, or why the run is not measured.
    pub measured: Result<Trial, String>,
    /// The command level before an edge. A marked trial has none.
    pub from: Option<f64>,
    /// The gains the target reported for the trial's first tick.
    pub gains: Vec<(String, f64)>,
    pub facts: Facts,
    /// First and last source time of the drawn window.
    pub window: [u64; 2],
    /// The original observations inside the window.
    pub response: Arc<[WatchEvent]>,
    pub command: Arc<[WatchEvent]>,
    /// Journal entries that question which values were active.
    pub writes: Vec<String>,
    /// The verified build and boot of the response stream.
    pub identity: [Option<String>; 2],
}

fn sample(event: &WatchEvent) -> Option<(u64, f64)> {
    match event {
        WatchEvent::Sample(s) => Some((s.time_us, number(&s.value)?)),
        WatchEvent::Gap { .. } => None,
    }
}

/// The events from the observation at or before `start` through the one at
/// or after `end`. Fails at the first event a measurement cannot use.
fn bracket<'a>(
    name: &str,
    events: &'a [WatchEvent],
    start: u64,
    end: u64,
) -> Result<&'a [WatchEvent], String> {
    let after = events.partition_point(|e| e.time_us() < start);
    let first = if events.get(after).is_some_and(|e| e.time_us() == start) {
        after
    } else {
        after
            .checked_sub(1)
            .ok_or_else(|| format!("{name}: no observation at or before {start} µs"))?
    };
    let past = events.partition_point(|e| e.time_us() <= end);
    let last = if past > 0 && events[past - 1].time_us() == end {
        past - 1
    } else if past < events.len() {
        past
    } else {
        return Err(format!("{name}: no observation at or after {end} µs"));
    };
    if past.saturating_sub(after) > HISTORY_LIMIT {
        return Err(format!(
            "{name}: more than {HISTORY_LIMIT} events in the window"
        ));
    }
    let window = &events[first..=last];
    let mut previous: Option<&verlet_core::Sample> = None;
    for event in window {
        let s = match event {
            WatchEvent::Sample(s) => s,
            WatchEvent::Gap { time_us, count, .. } => {
                return Err(format!("{name}: {count} missing at {time_us} µs"));
            }
        };
        let at = s.time_us;
        if number(&s.value).is_none() {
            return Err(format!("{name}: no finite value at {at} µs"));
        }
        if let Some(p) = previous {
            if p.sequence.checked_add(1) != Some(s.sequence) {
                return Err(format!("{name}: sequence skips at {at} µs"));
            }
            if p.time_us >= at {
                return Err(format!("{name}: timestamp repeats or reverses at {at} µs"));
            }
        }
        previous = Some(s);
    }
    Ok(window)
}

/// The events with a source time in `[start, end]`, as recorded.
fn slice(events: &[WatchEvent], start: u64, end: u64) -> Arc<[WatchEvent]> {
    let first = events.partition_point(|e| e.time_us() < start);
    let past = events.partition_point(|e| e.time_us() <= end);
    events[first..past.max(first)].into()
}

/// Measures the response to the command edge that fired at `at`.
/// Returns its samples from zero and the command level before the edge.
fn edge_trial(
    response: (&str, &[WatchEvent]),
    command: (&str, &[WatchEvent]),
    at: usize,
    span: Span,
) -> Result<(Trial, f64), String> {
    let (zero, to) = sample(&command.1[at]).expect("an edge fires on a finite sample");
    let (before, from) = sample(&command.1[at - 1]).expect("an edge follows a finite sample");
    let [start, end] = span.around(zero);
    let name = command.0;
    for (time, level) in bracket(name, command.1, start, end)?
        .iter()
        .filter_map(sample)
    {
        if time >= start && time < zero && level != from {
            return Err(format!("{name}: not constant before the step at {time} µs"));
        }
        if time >= zero && time <= end && level != to {
            return Err(format!("{name}: changes again at {time} µs"));
        }
    }
    let points: Vec<_> = bracket(response.0, response.1, start, end)?
        .iter()
        .filter_map(sample)
        .filter(|(time, _)| (zero..=end).contains(time))
        .map(|(time, value)| Point {
            offset_us: time - zero,
            value,
        })
        .collect();
    if points.len() < 2 {
        return Err(format!(
            "{}: fewer than two samples from the step to the end",
            response.0
        ));
    }
    let trial = Trial {
        marker: 0,
        start_us: zero,
        uncertainty_us: Some(zero - before),
        command: to,
        gains: Vec::new(),
        points,
        state: State::Complete,
    };
    Ok((trial, from))
}

/// Why a marked trial is left out. An interrupted one names its first
/// unusable observation.
fn trial_problem(trial: &Trial, columns: &[Vec<WatchEvent>], names: &[String]) -> Option<String> {
    let end = trial.start_us + trial.duration_us();
    Some(match trial.state {
        State::Complete if trial.duration_us() > HISTORY_US => "Longer than 10 s".into(),
        State::Complete if trial.points.len() > HISTORY_LIMIT => {
            format!("More than {HISTORY_LIMIT} samples")
        }
        State::Complete if trial.points.len() < 2 => "Fewer than two samples".into(),
        State::Complete => return None,
        State::Running => "No later trial starts in this recording".into(),
        State::Partial => "The sample before the trial was not recorded".into(),
        State::Mixed => "The target changed gains during the trial".into(),
        State::Retargeted => "The command moved during the trial".into(),
        State::Interrupted => columns
            .iter()
            .zip(names)
            .find_map(|(events, name)| bracket(name, events, trial.start_us, end).err())
            .unwrap_or_else(|| "An observation is missing or out of order".into()),
    })
}

/// Finds every step of a recording. Fails when the mapping cannot be measured.
pub fn scan(source: &Arc<Source>, roles: &Roles, method: &Method) -> Result<Scan, String> {
    let missing = |key: &Key| format!("{key} is not recorded in {}", source.name);
    let response = source
        .find(&roles.response)
        .ok_or_else(|| missing(&roles.response))?;
    let declared = |channel: usize| {
        source
            .declared(channel)
            .filter(|_| source.measurable(channel))
            .ok_or_else(|| {
                format!(
                    "{} is not an f32 or an integer up to 32 bits",
                    source.channels[channel].name
                )
            })
    };
    let (channels, gains): (Vec<(&'static str, usize)>, Vec<String>) = match method {
        Method::Edge(_) => {
            let key = roles.command.as_ref().ok_or("Choose the command signal.")?;
            let command = source.find(key).ok_or_else(|| missing(key))?;
            (vec![("response", response), ("command", command)], vec![])
        }
        Method::Trial => {
            let fields = source.trial_fields(response).ok_or_else(|| {
                format!(
                    "{} has no trial, command and gains_changed fields beside it",
                    source.channels[response].name
                )
            })?;
            let mut channels = vec![
                ("response", response),
                ("command", fields.command),
                ("marker", fields.marker),
            ];
            channels.extend(fields.gains.iter().map(|(_, c)| ("gain", *c)));
            channels.push(("changed", fields.changed));
            (channels, fields.gains.into_iter().map(|(n, _)| n).collect())
        }
    };
    let command = channels[1].1;
    let facts = Facts {
        clock: source.clock(response),
        response: declared(response)?,
        command: declared(command)?,
    };
    if source.clock(command) != facts.clock {
        return Err("The command and the response use different clocks.".into());
    }
    if facts.response.unit != facts.command.unit {
        let unit = |d: &Declared| {
            d.unit
                .as_ref()
                .map_or_else(|| "no unit".into(), ToString::to_string)
        };
        return Err(format!(
            "The response is in {} and the command in {}.",
            unit(&facts.response),
            unit(&facts.command)
        ));
    }
    let names: Vec<_> = channels
        .iter()
        .map(|(_, c)| source.channels[*c].name.clone())
        .collect();
    let columns: Vec<_> = channels.iter().map(|(_, c)| source.events(*c)).collect();
    let mut scan = Scan {
        source: source.clone(),
        facts,
        steps: Vec::new(),
        anchor_stream: source.channels[response].stream,
        roles: channels,
        method: *method,
        columns,
        edges: Vec::new(),
        trials: Vec::new(),
        gains,
    };
    match method {
        Method::Edge(edge) => {
            edge.span.fit(scan.facts.response.rate_hz)?;
            edge.span.fit(scan.facts.command.rate_hz)?;
            scan.anchor_stream = source.channels[command].stream;
            let mut detector = Detector::new(Edge::new(edge.slope, edge.level, edge.hysteresis)?);
            let (response, command) = (&scan.columns[0], &scan.columns[1]);
            for (at, event) in command.iter().enumerate() {
                let Some(hit) = detector.feed(Event::from(event)) else {
                    continue;
                };
                let measured =
                    edge_trial((&names[0], response), (&names[1], command), at, edge.span);
                scan.steps.push(Step {
                    time_us: hit.sample.time_us,
                    sequence: hit.sample.sequence,
                    uncertainty_us: Some(hit.sample.time_us - hit.previous.time_us),
                    marker: None,
                    excluded: measured.err(),
                });
                scan.edges.push(at);
            }
        }
        Method::Trial => {
            let gains: Vec<&[WatchEvent]> = scan.columns[3..scan.columns.len() - 1]
                .iter()
                .map(Vec::as_slice)
                .collect();
            scan.trials = extract(&Columns {
                response: &scan.columns[0],
                command: &scan.columns[1],
                marker: &scan.columns[2],
                gains: &gains,
                changed: scan.columns.last().expect("change flag"),
            });
            let response = &scan.columns[0];
            for trial in &scan.trials {
                let at = response.partition_point(|e| e.time_us() < trial.start_us);
                let WatchEvent::Sample(first) = &response[at] else {
                    unreachable!("a trial starts on a sample")
                };
                scan.steps.push(Step {
                    time_us: trial.start_us,
                    sequence: first.sequence,
                    uncertainty_us: trial.uncertainty_us,
                    marker: Some(trial.marker),
                    excluded: trial_problem(trial, &scan.columns, &names),
                });
            }
        }
    }
    Ok(scan)
}

impl Scan {
    /// The step that a saved anchor names. A trial counter is not compared.
    pub fn find(&self, sequence: u64, time_us: u64) -> Option<usize> {
        self.steps
            .iter()
            .position(|s| s.sequence == sequence && s.time_us == time_us)
    }

    pub fn run(&self, index: usize) -> Run {
        let step = self.steps[index].clone();
        let names = |i: usize| self.source.channels[self.roles[i].1].name.as_str();
        let (response, command) = (&self.columns[0], &self.columns[1]);
        let (measured, from, gains, window) = match &self.method {
            Method::Edge(edge) => {
                let result = edge_trial(
                    (names(0), response),
                    (names(1), command),
                    self.edges[index],
                    edge.span,
                );
                let (trial, from) = match result {
                    Ok((trial, from)) => (Ok(trial), Some(from)),
                    Err(reason) => (Err(reason), None),
                };
                (trial, from, Vec::new(), edge.span.around(step.time_us))
            }
            Method::Trial => {
                let trial = &self.trials[index];
                let gains = self
                    .gains
                    .iter()
                    .cloned()
                    .zip(trial.gains.clone())
                    .collect();
                let window = [trial.start_us, trial.start_us + trial.duration_us()];
                let measured = match &step.excluded {
                    None => Ok(trial.clone()),
                    Some(reason) => Err(reason.clone()),
                };
                (measured, None, gains, window)
            }
        };
        let [start, end] = window;
        Run {
            measured,
            from,
            gains,
            facts: self.facts.clone(),
            window,
            response: slice(response, start, end),
            command: slice(command, start, end),
            writes: self.writes(start, end),
            identity: self.source.identity(self.roles[0].1),
            step,
        }
    }

    /// Recorded writes between the first and last response event of a window,
    /// and writes the recorder lost anywhere in the file.
    fn writes(&self, start: u64, end: u64) -> Vec<String> {
        let response = &self.columns[0];
        let positions = &self.source.index[self.source.channels[self.roles[0].1].stream];
        let first = response.partition_point(|e| e.time_us() < start);
        let past = response.partition_point(|e| e.time_us() <= end);
        let inside = |position: usize| {
            past > first && position > positions[first] && position <= positions[past - 1]
        };
        self.source
            .recording
            .changes()
            .iter()
            .filter_map(|change| match &change.kind {
                ChangeKind::Missed { count } => {
                    Some(format!("The recorder lost {count} writes in this file"))
                }
                ChangeKind::Write(write) if inside(change.position) => Some(format!(
                    "{} written during the run, {}",
                    write.id,
                    match &write.outcome {
                        Outcome::Acknowledged => "acknowledged".into(),
                        Outcome::Rejected(why) => format!("rejected: {why}"),
                        Outcome::Unknown(why) => format!("outcome unknown: {why}"),
                    }
                )),
                ChangeKind::Write(_) => None,
            })
            .collect()
    }
}

/// The step metrics that the strip and its details show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Rise,
    Overshoot,
    Settling,
    SteadyError,
    Rms,
    AbsoluteError,
}

/// One run measured over the shared window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub metrics: Metrics,
    /// The first response sample. A late one biases every normalized value.
    pub start: f64,
    /// The command the response should reach.
    pub command: f64,
    pub samples: usize,
    /// Why the normalized step metrics are withheld.
    pub withheld: Option<&'static str>,
}

impl Measured {
    /// Microseconds, percent, or the response unit. A missing value has a reason.
    pub fn value(&self, metric: Metric) -> Result<f64, &'static str> {
        let m = &self.metrics;
        let value = match metric {
            Metric::Rise => m.rise_us,
            Metric::Overshoot => m.overshoot_percent,
            Metric::Settling => m.settling_us.map(|us| us as f64),
            Metric::SteadyError => m.steady_error,
            Metric::Rms => Some(m.rms_error),
            Metric::AbsoluteError => Some(m.absolute_error),
        };
        value.ok_or_else(|| {
            if let Some(reason) = self.withheld {
                return reason;
            }
            let reached = m
                .peak
                .map_or(0., |p| (p.value - self.start) / (self.command - self.start));
            match metric {
                Metric::Rise if reached < 0.1 => "Never reached 10% of the step",
                Metric::Rise => "Never reached 90% of the step",
                _ => "Not settled in window",
            }
        })
    }
}

impl Run {
    /// Measures the samples from zero through `window_us`.
    pub fn measure(&self, window_us: u64) -> Option<Measured> {
        let trial = self.measured.as_ref().ok()?;
        let mut metrics = trial.metrics(window_us);
        let start = trial.points[0].value;
        let step = trial.command - start;
        let withheld = if step == 0. {
            Some("The response starts at the command")
        } else if self
            .from
            .is_some_and(|from| (trial.command - from) * step < 0.)
        {
            Some("The response starts beyond the command")
        } else {
            None
        };
        if withheld.is_some() {
            metrics = Metrics {
                rise_us: None,
                overshoot_percent: None,
                peak: None,
                settling_us: None,
                steady_error: None,
                ..metrics
            };
        }
        Some(Measured {
            metrics,
            start,
            command: trial.command,
            samples: trial
                .points
                .partition_point(|p| p.offset_us <= window_us)
                .max(1),
            withheld,
        })
    }
}

/// Both runs over one window, each measured on its own.
pub struct Comparison {
    /// Time from zero that both runs were measured over.
    pub window_us: u64,
    /// The marked trials differ in length by more than one sample.
    pub truncated: bool,
    pub rows: [Option<Measured>; 2],
    /// Why no numeric change is shown.
    pub mismatches: Vec<String>,
}

impl Comparison {
    /// Candidate minus baseline, from the unrounded values.
    pub fn change(&self, metric: Metric) -> Option<f64> {
        let [Some(baseline), Some(candidate)] = &self.rows else {
            return None;
        };
        if !self.mismatches.is_empty() {
            return None;
        }
        Some(candidate.value(metric).ok()? - baseline.value(metric).ok()?)
    }
}

/// Measures the baseline and the candidate. Either may be absent or excluded.
pub fn compare(runs: [Option<&Run>; 2], method: &Method) -> Comparison {
    let trials = runs.map(|r| r.and_then(|r| r.measured.as_ref().ok()));
    let (window_us, truncated) = match (method, trials) {
        (Method::Edge(edge), _) => (edge.span.post_us, false),
        (Method::Trial, [Some(a), Some(b)]) => {
            let (window, similar) = a.shared_window(b);
            (window, !similar)
        }
        (Method::Trial, [a, b]) => (a.or(b).map_or(0, Trial::duration_us), false),
    };
    let rows = runs.map(|r| r.and_then(|r| r.measure(window_us)));
    let mut mismatches = Vec::new();
    if let [Some(a), Some(b)] = runs {
        let mut differ = |what: &str, a: String, b: String| {
            if a != b {
                mismatches.push(format!("{what} differ ({a}, {b})"));
            }
        };
        let unit = |d: &Declared| {
            d.unit
                .as_ref()
                .map_or_else(|| "none".into(), ToString::to_string)
        };
        let (fa, fb) = (&a.facts, &b.facts);
        differ("Clocks", fa.clock.to_string(), fb.clock.to_string());
        for (name, a, b) in [
            ("Response", &fa.response, &fb.response),
            ("Command", &fa.command, &fb.command),
        ] {
            differ(&format!("{name} units"), unit(a), unit(b));
            differ(&format!("{name} types"), a.ty.to_string(), b.ty.to_string());
            differ(
                &format!("{name} rates"),
                format!("{} Hz", a.rate_hz),
                format!("{} Hz", b.rate_hz),
            );
        }
        if let [Some(ma), Some(mb)] = &rows {
            let level = |from: Option<f64>, m: &Measured| match from {
                Some(from) => format!("{from} to {}", m.command),
                None => m.command.to_string(),
            };
            differ("Command levels", level(a.from, ma), level(b.from, mb));
            let direction =
                |m: &Measured| if m.command >= m.start { "up" } else { "down" }.to_owned();
            differ("Step directions", direction(ma), direction(mb));
        }
    }
    Comparison {
        window_us,
        truncated,
        rows,
        mismatches,
    }
}
