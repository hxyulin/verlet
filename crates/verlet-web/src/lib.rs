//! Read-only views of Verlet data in the browser. [`Replay`] plays a local
//! recording and opens no connection. [`Live`] follows one signal of a
//! session that `verlet serve` relays. Both draw through the chart workspace
//! that the desktop's charts are built from.

#[cfg(target_arch = "wasm32")]
mod chart;
mod live;

pub use live::Live;

use std::{rc::Rc, sync::Arc};
use verlet_core::{Descriptor, Selector, Type, Value, WatchEvent};
use verlet_recording::{Event, Recording};
use verlet_ui::tracks::{Track, Tracks};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

struct Signal {
    // Index of the recording stream or catalog row that carries this field.
    source: usize,
    path: Vec<Selector>,
    label: String,
}

const MAX_SIGNALS: usize = 4096;
const MAX_NODES: usize = 16384;

fn append(path: &mut String, step: &Selector) {
    if matches!(step, Selector::Field(_)) {
        path.push('.');
    }
    path.push_str(&step.to_string());
}

enum Limit {
    Nodes,
    Signals,
}

// Bound schema expansion independently of sample count. A nested array can
// describe many more paths than its source has populated.
fn expand(
    source: usize,
    desc: &Descriptor,
    prefix: &str,
    path: &mut Vec<Selector>,
    out: &mut Vec<Signal>,
    remaining: &mut usize,
) -> Result<(), Limit> {
    *remaining = remaining.checked_sub(1).ok_or(Limit::Nodes)?;
    let mut child = |step, desc: &Descriptor| {
        path.push(step);
        let result = expand(source, desc, prefix, path, out, remaining);
        path.pop();
        result
    };
    match &desc.ty {
        Type::Record { fields, .. } => {
            for field in fields {
                child(Selector::Field(field.name.clone()), &field.value)?;
            }
        }
        Type::Array { element, length } => {
            for i in 0..length.maximum() {
                child(Selector::Index(i), element)?;
            }
        }
        Type::Scalar(_) | Type::InvocationId => {
            if out.len() >= MAX_SIGNALS {
                return Err(Limit::Signals);
            }
            let mut label = prefix.to_owned();
            for step in path.iter() {
                append(&mut label, step);
            }
            label.push_str(&format!(" · {}", desc.ty));
            if let Some(unit) = &desc.unit {
                label.push_str(&format!(" · {unit}"));
            }
            out.push(Signal {
                source,
                path: path.clone(),
                label,
            });
        }
    }
    Ok(())
}

fn value<'a>(event: &'a Event, path: &[Selector]) -> Option<&'a Value> {
    match &event.observation {
        WatchEvent::Sample(s) => s.value.select(path).ok(),
        WatchEvent::Gap { .. } => None,
    }
}

// Subtract an integer origin before converting counters above 2^53.
fn ordinate(v: &Value, origin: u64) -> Option<f64> {
    Some(match v {
        Value::F32(x) if x.is_finite() => f64::from(*x),
        Value::U8(x) => f64::from(*x),
        Value::U16(x) => f64::from(*x),
        Value::U32(x) => f64::from(*x),
        Value::I8(x) => f64::from(*x),
        Value::I16(x) => f64::from(*x),
        Value::I32(x) => f64::from(*x),
        Value::Bool(x) => f64::from(*x),
        Value::U64(x) | Value::InvocationId(x) => (i128::from(*x) - i128::from(origin)) as f64,
        _ => return None,
    })
}

#[derive(Default)]
struct Trace {
    // Normalized time and height. None breaks the path.
    points: Vec<Option<[f32; 2]>>,
    // Normalized times of missing observations, drawn as ticks.
    gaps: Vec<f32>,
    range: String,
}

impl Trace {
    fn new(events: &[Event], indices: &[usize], path: &[Selector], duration: u64) -> Self {
        let samples: Vec<_> = indices
            .iter()
            .map(|&i| {
                let at = events[i].elapsed_us as f64 / duration.max(1) as f64;
                (at, value(&events[i], path))
            })
            .collect();
        Self::reduce(&samples)
    }

    // Each sample pairs a normalized time with its value, in acquisition
    // order. None marks a missing observation or an absent field.
    fn reduce(samples: &[(f64, Option<&Value>)]) -> Self {
        let origin = samples
            .iter()
            .find_map(|(_, v)| match v {
                Some(Value::U64(n) | Value::InvocationId(n)) => Some(*n),
                _ => None,
            })
            .unwrap_or(0);
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let mut min = None;
        let mut max = None;
        for (_, v) in samples {
            if let Some(v) = *v
                && let Some(y) = ordinate(v, origin)
            {
                if y < low {
                    low = y;
                    min = Some(v);
                }
                if y > high {
                    high = y;
                    max = Some(v);
                }
            }
        }
        let (Some(min), Some(max)) = (min, max) else {
            return Self {
                range: "No finite samples".into(),
                ..Self::default()
            };
        };
        let mut points = Vec::new();
        // Keep the first, extrema and last in acquisition order. Split at
        // missing observations before reducing so even narrow gaps survive.
        let height = |s: &(f64, Option<&Value>)| {
            let y = ordinate(s.1?, origin)?;
            Some(if high == low {
                0.5
            } else {
                (y - low) / (high - low)
            })
        };
        for run in samples
            .split(|s| height(s).is_none())
            .filter(|r| !r.is_empty())
        {
            if !points.is_empty() {
                points.push(None);
            }
            for bucket in run.chunk_by(|a, b| (a.0 * 2048.) as u32 == (b.0 * 2048.) as u32) {
                let mut bottom = (0, height(&bucket[0]));
                let mut top = bottom;
                for (i, s) in bucket.iter().enumerate().skip(1) {
                    let y = height(s);
                    if y < bottom.1 {
                        bottom = (i, y);
                    }
                    if y > top.1 {
                        top = (i, y);
                    }
                }
                let mut keep = [0, bottom.0, top.0, bucket.len() - 1];
                keep.sort_unstable();
                for group in keep.chunk_by(|a, b| a == b) {
                    let s = &bucket[group[0]];
                    points.push(height(s).map(|y| [s.0 as f32, y as f32]));
                }
            }
        }
        Self {
            points,
            gaps: Vec::new(),
            range: format!("Min {min}   ·   Max {max}"),
        }
    }

    // Normalized x/y pairs for a 2D canvas. NaN pairs separate runs.
    fn xy(&self) -> Vec<f32> {
        self.points
            .iter()
            .flat_map(|point| point.unwrap_or([f32::NAN; 2]))
            .collect()
    }
}

fn label(track: &Track) -> String {
    let mut label = format!(
        "{} · {} · {}",
        track.stream + 1,
        track.name,
        track.descriptor.ty
    );
    if let Some(unit) = &track.descriptor.unit {
        label.push_str(&format!(" · {unit}"));
    }
    label
}

/// A local recording and the field that the page's own controls read. The
/// chart workspace shows more signals from the same tracks. The page's time
/// is recorder elapsed time, including when two streams use different device
/// clocks.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Replay {
    tracks: Rc<Tracks>,
    selected: usize,
    trace: Rc<Trace>,
}

impl Replay {
    /// Normalized chart coordinates. Missing points separate runs.
    pub fn points(&self) -> &[Option<[f32; 2]>] {
        &self.trace.points
    }

    // Recorder order within the selected field's stream.
    fn indices(&self) -> &[usize] {
        &self.tracks.by_stream[self.tracks.tracks[self.selected].stream]
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Replay {
    /// Normalized x/y pairs for the browser's 2D canvas. NaN pairs separate runs.
    #[cfg(any(target_arch = "wasm32", test))]
    pub fn trace_xy(&self) -> Vec<f32> {
        self.trace.xy()
    }

    /// Decode bytes with the same schema, CRC and size checks as desktop replay.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(bytes: &[u8]) -> Result<Replay, String> {
        let file = Recording::from_reader(bytes).map_err(|e| e.to_string())?;
        let tracks = Tracks::new(Arc::new(file))?;
        if tracks.tracks.is_empty() {
            return Err("This recording contains no scalar signals".into());
        }
        let mut replay = Self {
            tracks: Rc::new(tracks),
            selected: 0,
            trace: Rc::default(),
        };
        replay.select(0)?;
        Ok(replay)
    }

    pub fn labels(&self) -> Vec<String> {
        self.tracks.tracks.iter().map(label).collect()
    }

    pub fn duration_us(&self) -> f64 {
        self.tracks.recording.duration_us() as f64
    }

    pub fn select(&mut self, index: usize) -> Result<(), String> {
        let track = self.tracks.tracks.get(index).ok_or("Unknown signal")?;
        self.selected = index;
        let file = &self.tracks.recording;
        self.trace = Rc::new(Trace::new(
            file.seek(0),
            &self.tracks.by_stream[track.stream],
            &track.selection,
            file.duration_us(),
        ));
        Ok(())
    }

    pub fn summary(&self) -> String {
        let file = &self.tracks.recording;
        let stream = &file.streams()[self.tracks.tracks[self.selected].stream];
        let mut s = format!(
            "{}   ·   {} Hz requested   ·   {}",
            self.trace.range, stream.rate_hz, stream.target
        );
        if let Some((code, message)) = &stream.failure {
            s.push_str(&format!("   ·   Stream ended with {code} ({message})"));
        }
        s
    }

    pub fn readout(&self, us: f64) -> String {
        let events = self.tracks.recording.seek(0);
        let indices = self.indices();
        let end = indices.partition_point(|&i| events[i].elapsed_us <= us.round() as u64);
        let Some(&index) = indices[..end].last() else {
            return "Awaiting sample".into();
        };
        match &events[index].observation {
            WatchEvent::Gap { count, reason, .. } => format!("Gap · {count} missing ({reason})"),
            WatchEvent::Sample(sample) => sample
                .value
                .select(&self.tracks.tracks[self.selected].selection)
                .map_or_else(|_| "Field absent".into(), ToString::to_string),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verlet_core::{GapReason, Sample};

    const EXAMPLE: &[u8] = include_bytes!("../../verlet-recording/tests/fixtures/v1-39359e3.mcap");

    #[test]
    fn example_playhead_and_shared_chart_agree_on_the_recorded_peak() {
        let mut replay =
            Replay::new(include_bytes!("../../../docs/examples/pi-gain-step.mcap")).unwrap();
        let mut viewer = verlet_ui::viewer::Viewer::default();
        viewer.open(replay.tracks.clone());
        for time in [2_810_000, 7_025_000] {
            viewer.seek(time);
            let values = viewer.readings();
            assert_eq!(values.len(), 2);
            for (index, (_, value)) in values.into_iter().enumerate() {
                replay.select(index).unwrap();
                assert_eq!(value, Some(replay.readout(time as f64)));
            }
        }
    }

    #[test]
    fn local_bytes_expand_record_fields_and_seek_on_recorder_time() {
        let mut replay = Replay::new(EXAMPLE).unwrap();
        assert_eq!(replay.labels().len(), 4);
        assert!(replay.labels()[0].contains("motor.state.speed · f32 · rad/s"));
        assert_eq!(replay.readout(0.), "Awaiting sample");
        let t = replay.tracks.recording.seek(0)[0].elapsed_us;
        assert_eq!(replay.readout(t as f64), "8");
        assert_eq!(replay.readout(replay.duration_us()), "8.2");
        replay.select(1).unwrap();
        assert_eq!(replay.readout(replay.duration_us()), "1.5");
        assert!(replay.points().iter().all(|p| p.unwrap()[1] == 0.5));
        replay.select(3).unwrap();
        assert_eq!(replay.readout(replay.duration_us()), "8.2");
        assert!(replay.select(4).is_err());
        assert_eq!(replay.readout(replay.duration_us()), "8.2");
    }

    #[test]
    fn invalid_files_are_rejected() {
        assert!(Replay::new(&[]).is_err());
        assert!(Replay::new(&EXAMPLE[..EXAMPLE.len() / 2]).is_err());
    }

    fn event(time: u64, value: Value) -> Event {
        Event {
            stream: 0,
            elapsed_us: time,
            observation: WatchEvent::Sample(Sample {
                sequence: time,
                time_us: time,
                value,
            }),
        }
    }

    #[test]
    fn large_counters_retain_extrema_in_order_inside_one_bucket() {
        let base = 1 << 60;
        let events: Vec<_> = [2, 3, 4, 1, 0, 2]
            .into_iter()
            .enumerate()
            .map(|(i, n)| event(i as u64, Value::U64(base + n)))
            .collect();
        let trace = Trace::new(&events, &[0, 1, 2, 3, 4, 5], &[], 1_000_000);
        let heights: Vec<_> = trace.points.iter().map(|p| p.unwrap()[1]).collect();
        assert_eq!(heights, [0.5, 1., 0., 0.5]);
        assert!(trace.range.contains(&(base + 4).to_string()));
    }

    #[test]
    fn gaps_absent_elements_and_nonfinite_values_separate_runs() {
        let point = |time, y| event(time, Value::Array(vec![Value::F32(y)]));
        let events = [
            point(1, 1.),
            event(2, Value::Array(vec![])),
            point(3, 2.),
            point(4, f32::NAN),
            point(5, 3.),
            Event {
                stream: 0,
                elapsed_us: 6,
                observation: WatchEvent::Gap {
                    sequence: 6,
                    time_us: 6,
                    count: 1,
                    reason: GapReason::LatePoll,
                },
            },
            point(7, 4.),
        ];
        let trace = Trace::new(
            &events,
            &[0, 1, 2, 3, 4, 5, 6],
            &[Selector::Index(0)],
            1_000_000,
        );
        assert_eq!(trace.points.len(), 7);
        let mut replay = Replay::new(EXAMPLE).unwrap();
        replay.trace = Rc::new(trace);
        let pairs = replay.trace_xy();
        assert_eq!(pairs.len(), 14);
        for (i, pair) in pairs.as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(pair.iter().all(|n| n.is_nan()), i % 2 == 1);
            assert_eq!(replay.points()[i].is_some(), i % 2 == 0);
        }
    }
}
