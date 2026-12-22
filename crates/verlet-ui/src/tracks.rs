//! The scalar fields of a decoded recording, indexed for replay. Windows are
//! cut on each stream's source clock. The recorder's elapsed time only places
//! the playhead.
use crate::{HISTORY_LIMIT, Snapshot, plot::Window};
use std::{cell::RefCell, ops::Range, sync::Arc};
use verlet_core::{ClockSource, Descriptor, Selector, Type, WatchEvent};
use verlet_recording::Recording;

pub struct Track {
    pub stream: usize,
    pub name: String,
    pub label: String,
    origin: Option<ElfNames>,
    pub descriptor: Descriptor,
    pub selection: Vec<Selector>,
    cache: RefCell<Option<(Window, Snapshot)>>,
}

// Origin metadata is optional and opaque to the MCAP reader. Only use it for display.
#[derive(serde::Deserialize)]
struct ElfNames {
    source: String,
    display_path: String,
    full_path: String,
}

impl Track {
    pub fn detail(&self) -> String {
        match &self.origin {
            Some(o) => format!("{}\n{}\n{}", self.name, o.display_path, o.full_path),
            None => self.name.clone(),
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || self.name.to_lowercase().contains(query)
            || self.label.to_lowercase().contains(query)
            || self.origin.as_ref().is_some_and(|o| {
                o.display_path.to_lowercase().contains(query)
                    || o.full_path.to_lowercase().contains(query)
            })
    }
}

/// The path of a stream with the selection that its recorder made.
pub fn stream_name(stream: &verlet_recording::Stream) -> String {
    let mut name = stream.path.clone();
    for step in &stream.selection {
        if matches!(step, Selector::Field(_)) {
            name.push('.');
        }
        name.push_str(&step.to_string());
    }
    name
}

/// A recording with one [`Track`] per scalar field.
pub struct Tracks {
    pub recording: Arc<Recording>,
    pub tracks: Vec<Track>,
    /// Indices into the recording's events, per stream, in recorder order.
    pub by_stream: Arc<[Vec<usize>]>,
}

impl Tracks {
    pub fn new(recording: Arc<Recording>) -> Result<Self, String> {
        let mut by_stream = vec![vec![]; recording.streams().len()];
        for (index, event) in recording.seek(0).iter().enumerate() {
            by_stream[event.stream].push(index);
        }
        Self::indexed(recording, by_stream.into())
    }

    /// Another view of a recording that [`Tracks::new`] already indexed.
    pub fn indexed(
        recording: Arc<Recording>,
        by_stream: Arc<[Vec<usize>]>,
    ) -> Result<Self, String> {
        let mut tracks = vec![];
        let mut budget = 4096;
        for (index, s) in recording.streams().iter().enumerate() {
            let name = stream_name(s);
            flatten(
                &mut tracks,
                index,
                name,
                &s.descriptor,
                &mut vec![],
                &mut budget,
            )?;
            if matches!(s.descriptor.ty, Type::Scalar(_))
                && let Some(raw) = s.origin_json.as_deref()
                && let Ok(origin) = serde_json::from_str::<ElfNames>(raw)
                && origin.source == "elf"
                && [&origin.display_path, &origin.full_path]
                    .iter()
                    .all(|p| !p.is_empty() && !p.contains(char::is_control))
            {
                tracks.last_mut().expect("scalar track").origin = Some(origin);
            }
        }
        let paths: Vec<_> = tracks
            .iter()
            .map(|t| {
                t.origin
                    .as_ref()
                    .map_or(t.name.as_str(), |o| o.display_path.as_str())
            })
            .collect();
        let mut counts = std::collections::HashMap::new();
        for &path in &paths {
            *counts.entry(path).or_insert(0usize) += 1;
        }
        let labels: Vec<_> = verlet_core::short_labels(&paths)
            .into_iter()
            .zip(&tracks)
            .map(|(label, t)| {
                if counts.get(label).is_some_and(|&n| n > 1) {
                    format!("{label} · stream {}", t.stream + 1)
                } else {
                    label.to_owned()
                }
            })
            .collect();
        for (track, label) in tracks.iter_mut().zip(labels) {
            track.label = label;
        }
        Ok(Self {
            recording,
            tracks,
            by_stream,
        })
    }

    pub fn clock(&self, track: &Track) -> ClockSource {
        self.recording.streams()[track.stream].clock
    }

    /// Drop the cached window of each track that `keep` rejects.
    pub fn release(&self, keep: impl Fn(usize) -> bool) {
        for (i, t) in self.tracks.iter().enumerate() {
            if !keep(i) {
                t.cache.take();
            }
        }
    }

    // Align streams in the same source domain. The file timeline uses
    // receipt time, so no offset between target and host clocks is assumed.
    /// The window of `span` around the recorder position `pos`, with the
    /// source time of the newest observation received by then.
    pub fn window(&self, clock: ClockSource, pos: u64, span: u64) -> (Window, Option<u64>) {
        let all = self.recording.seek(0);
        let mut current = None;
        let mut first = u64::MAX;
        let mut last = 0;
        for (i, s) in self.recording.streams().iter().enumerate() {
            let indices = &self.by_stream[i];
            if s.clock != clock || indices.is_empty() {
                continue;
            }
            first = first.min(all[indices[0]].observation.time_us());
            last = last.max(all[indices[indices.len() - 1]].observation.time_us());
            let end = indices.partition_point(|&j| all[j].elapsed_us <= pos);
            if end > 0 {
                current = current.max(Some(all[indices[end - 1]].observation.time_us()));
            }
        }
        let start = current
            .unwrap_or(first)
            .saturating_sub(span / 2)
            .min(last.saturating_sub(span))
            .max(first.min(last));
        (Window { start, span }, current)
    }

    pub fn history(&self, track: &Track, window: Window) -> Snapshot {
        if let Some((cached, data)) = &*track.cache.borrow()
            && *cached == window
        {
            return data.clone();
        }
        let data = self.project(track, window, false);
        track.cache.replace(Some((window, data.clone())));
        data
    }

    /// The last observation of a track at or before a source timestamp.
    pub fn event_at(&self, track: &Track, at: u64) -> Option<WatchEvent> {
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let end = indices.partition_point(|&i| all[i].observation.time_us() <= at);
        let event = &all[indices[end.checked_sub(1)?]].observation;
        Some(project_event(event, &track.selection))
    }

    // One bracketing observation on each side lets a slower trace resolve
    // cursor values at window boundaries without extrapolating.
    pub fn measure_history(&self, track: &Track, window: Window) -> Snapshot {
        self.project(track, window, true)
    }

    pub fn track_range(&self, track: &Track, window: Window) -> Range<usize> {
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let start = indices.partition_point(|&i| all[i].observation.time_us() < window.start);
        let end = indices.partition_point(|&i| all[i].observation.time_us() <= window.at(1.));
        start..end
    }

    fn project(&self, track: &Track, window: Window, bracket: bool) -> Snapshot {
        let indices = &self.by_stream[track.stream];
        let Range { start, end } = self.track_range(track, window);
        let pad = usize::from(bracket);
        let indices = &indices[start.saturating_sub(pad)
            ..(end + pad)
                .min(indices.len())
                .min(start + HISTORY_LIMIT + pad)];
        project(&self.recording, indices, &track.selection)
    }
}

fn project_event(event: &WatchEvent, selection: &[Selector]) -> WatchEvent {
    event
        .select(selection)
        .expect("track selection validated against the recording")
}

/// The selected field of the events at `indices`, in that order.
pub fn project(recording: &Recording, indices: &[usize], selection: &[Selector]) -> Snapshot {
    let all = recording.seek(0);
    Snapshot::new(
        indices
            .iter()
            .map(|&i| project_event(&all[i].observation, selection))
            .collect(),
    )
}

fn flatten(
    out: &mut Vec<Track>,
    stream: usize,
    name: String,
    d: &Descriptor,
    path: &mut Vec<Selector>,
    budget: &mut usize,
) -> Result<(), String> {
    if *budget == 0 {
        return Err("Recording exceeds 4096 display fields".into());
    }
    *budget -= 1;
    match &d.ty {
        Type::Record { fields, .. } => {
            for f in fields {
                path.push(Selector::Field(f.name.clone()));
                flatten(
                    out,
                    stream,
                    format!("{name}.{}", f.name),
                    &f.value,
                    path,
                    budget,
                )?;
                path.pop();
            }
        }
        Type::Array { element, length } => {
            for i in 0..length.maximum() {
                path.push(Selector::Index(i));
                flatten(out, stream, format!("{name}[{i}]"), element, path, budget)?;
                path.pop();
            }
        }
        _ => out.push(Track {
            stream,
            name,
            label: String::new(),
            origin: None,
            selection: path.clone(),
            descriptor: d.clone(),
            cache: Default::default(),
        }),
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use verlet_core::{
        Capability, Field, GapReason, MockHandlers, MockTarget, Operation, ScalarType, Signature,
        SourceError, Value, WatchOptions,
    };
    use verlet_recording::{Capture, Request};

    /// `test.speed` in rad/s and `test.flag`, sampled every 10 ms on the
    /// target clock from 0 to 70 ms. The observation at 30 ms is lost.
    pub(crate) fn recording() -> Tracks {
        let desc = Descriptor::record(
            "Reading",
            vec![
                Field::new(
                    "speed",
                    Descriptor::scalar(ScalarType::F32).with_unit("rad/s".parse().unwrap()),
                ),
                Field::new("flag", Descriptor::scalar(ScalarType::Bool)),
            ],
        );
        let mut board = MockTarget::new("bench".parse().unwrap());
        board
            .add_capability(
                Capability::new(
                    "test".parse().unwrap(),
                    vec![],
                    vec![Signature::Subscribe(desc)],
                ),
                &[Operation::Subscribe],
                MockHandlers::default().sample(|us| match us {
                    30_000 => Err(SourceError::Gap("lost".into())),
                    _ => Ok(Value::Record(
                        [
                            ("speed".into(), Value::F32(us as f32 / 10_000.)),
                            ("flag".into(), Value::Bool(us >= 40_000)),
                        ]
                        .into(),
                    )),
                }),
            )
            .unwrap();
        let request = Request {
            id: "test".parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        };
        let capture = Capture::subscribe(&board.open().unwrap(), [request]).unwrap();
        for _ in 0..8 {
            board.sample_due();
            board.advance_us(10_000).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gap.mcap");
        capture
            .write(&path, std::num::NonZeroU64::new(8), || false)
            .unwrap();
        Tracks::new(Arc::new(Recording::open(&path).unwrap())).unwrap()
    }

    fn times(data: &Snapshot) -> Vec<u64> {
        data.events.iter().map(WatchEvent::time_us).collect()
    }

    #[test]
    fn record_fields_become_tracks_that_keep_the_gap_and_its_timestamp() {
        let tracks = recording();
        let names: Vec<_> = tracks.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["test.speed", "test.flag"]);
        assert_eq!(tracks.tracks[0].label, "speed");
        let speed = &tracks.tracks[0];
        assert_eq!(tracks.clock(speed), ClockSource::Target);
        let all = Window {
            start: 0,
            span: 70_000,
        };
        let data = tracks.history(speed, all);
        assert_eq!(
            times(&data),
            [0, 10_000, 20_000, 30_000, 40_000, 50_000, 60_000, 70_000]
        );
        assert!(matches!(
            &data.events[3],
            WatchEvent::Gap { count: 1, reason: GapReason::Source(s), .. } if s == "lost"
        ));
        assert!(matches!(&data.events[4], WatchEvent::Sample(s) if s.value == Value::F32(4.)));
        // The same window returns the cached projection.
        assert!(tracks.history(speed, all) == data);
        // A lost observation is the reading until the next one arrives.
        assert!(matches!(
            tracks.event_at(speed, 39_999),
            Some(WatchEvent::Gap {
                time_us: 30_000,
                ..
            })
        ));
        assert!(matches!(
            tracks.event_at(speed, 40_000),
            Some(WatchEvent::Sample(s)) if s.time_us == 40_000
        ));
    }

    #[test]
    fn windows_are_cut_on_source_time_and_bracket_a_measurement() {
        let tracks = recording();
        let flag = &tracks.tracks[1];
        let inner = Window {
            start: 20_000,
            span: 20_000,
        };
        assert_eq!(tracks.track_range(flag, inner), 2..5);
        assert_eq!(
            times(&tracks.history(flag, inner)),
            [20_000, 30_000, 40_000]
        );
        // One observation beyond each edge resolves a cursor at the boundary.
        assert_eq!(
            times(&tracks.measure_history(flag, inner)),
            [10_000, 20_000, 30_000, 40_000, 50_000]
        );
        assert_eq!(
            times(&tracks.measure_history(flag, Window { start: 0, span: 0 })),
            [0, 10_000]
        );
    }

    #[test]
    fn the_playhead_maps_recorder_time_to_the_newest_source_timestamp() {
        let tracks = recording();
        let events = tracks.recording.seek(0);
        // Before the first receipt there is no reading yet.
        let before = events[0].elapsed_us.checked_sub(1);
        if let Some(before) = before {
            assert_eq!(tracks.window(ClockSource::Target, before, 20_000).1, None);
        }
        let (window, playhead) = tracks.window(ClockSource::Target, events[5].elapsed_us, 20_000);
        assert_eq!(playhead, Some(50_000));
        // The playhead sits in the middle of the window.
        assert_eq!((window.start, window.span), (40_000, 20_000));
        assert_eq!(window.x(50_000), 0.5);
        // Near either end the window stays inside the recorded range.
        let (first, _) = tracks.window(ClockSource::Target, events[0].elapsed_us, 20_000);
        assert_eq!(first.start, 0);
        let (last, playhead) = tracks.window(ClockSource::Target, u64::MAX, 20_000);
        assert_eq!((last.start, playhead), (50_000, Some(70_000)));
        // No stream uses the host clock, so nothing is selected on it.
        assert_eq!(tracks.window(ClockSource::Host, u64::MAX, 20_000).1, None);
    }
}
