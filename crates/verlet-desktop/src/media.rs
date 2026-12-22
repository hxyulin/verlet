//! Separate capture and playback lifetimes from live display readers.
use crate::{
    Desk, Session, SessionId, Tab,
    charts::{Charts, SignalId, Source},
    model::Snapshot,
    plot::Window,
    reader::LIMIT,
    states::Timeline,
};
use rxui::{Context, FileDialog, Task};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use verlet_core::{ClockSource, Descriptor, Selector, Type, WatchEvent, WatchOptions};
use verlet_desktop::derived::{Domain, End, Run};
use verlet_recording::{Capture, Recording, Request, Stats};

pub struct Job {
    pub session: SessionId,
    pub path: PathBuf,
    pub start: Instant,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<Result<Stats, String>>>,
}

impl Job {
    pub fn start(tab: &Tab, path: PathBuf) -> Result<Self, String> {
        let firmware = tab.work.session.firmware_identity();
        let requests: Vec<_> = tab
            .work
            .rows
            .iter()
            .filter(|r| r.running())
            .map(|r| {
                let s = tab.work.nodes[r.node]
                    .signal
                    .as_ref()
                    .expect("watch has a signal");
                Request {
                    id: s.id.clone(),
                    selection: s.selection.clone(),
                    options: WatchOptions::new(r.options.rate_hz)
                        .binding(r.binding.clone())
                        .clock(r.clock),
                    origin_json: tab.work.board.as_ref().and_then(|b| {
                        b.origins
                            .get(&s.id)
                            .map(|o| o.recording(firmware).to_string())
                    }),
                }
            })
            .collect();
        if requests.is_empty() {
            return Err("Start a watch before recording".into());
        }
        let session = tab.work.session.clone();
        let dest = path.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::Builder::new()
            .name("verlet-capture".into())
            .spawn(move || match session {
                Session::Local(session) => Capture::subscribe(&session, requests)
                    .and_then(|c| c.write(dest, None, || flag.load(Ordering::Acquire)))
                    .map_err(|e| e.to_string()),
                Session::Service(remote) => {
                    let mut job = remote
                        .handle
                        .record_connected(dest, requests)
                        .map_err(|e| e.to_string())?;
                    loop {
                        match job.state {
                            verlet_daemon::RecordingState::Complete => return Ok(job.stats),
                            verlet_daemon::RecordingState::Failed(e) => return Err(e.to_string()),
                            verlet_daemon::RecordingState::Running => {}
                        }
                        thread::sleep(Duration::from_millis(100));
                        let result = if flag.load(Ordering::Acquire) {
                            remote.handle.stop_recording(job.id)
                        } else {
                            remote.handle.recording(job.id)
                        };
                        match result {
                            Ok(status) => job = status,
                            // A full request queue leaves the writer running.
                            Err(e) if e.code() == "busy" => continue,
                            Err(e) => return Err(e.to_string()),
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            session: tab.work.id,
            path,
            start: Instant::now(),
            stop,
            handle: Some(handle),
        })
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }
    pub fn join(&mut self) -> Result<Stats, String> {
        self.handle
            .take()
            .expect("one join per capture")
            .join()
            .map_err(|_| "Recorder panicked".to_string())?
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
        // Also finish the MCAP footer when the application exits.
        if self.handle.is_some() {
            let _ = self.join();
        }
    }
}

#[derive(Default)]
pub struct Media {
    pub job: Option<Job>,
    pub monitor: Option<Task>,
    pub save_dialog: Option<rxui::DialogTask>,
    pub files: Vec<Playback>,
    pub selected: Option<usize>,
    pub saved: Option<String>,
}

impl Desk {
    pub fn save_dialog(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let token = self.active().work.charts.document.token.clone();
        self.error = None;
        let dialog = FileDialog::new()
            .title("Record active watches")
            .filter("MCAP", ["mcap"])
            .file_name(name.to_owned());
        // Keep shared commands from changing the recording inputs while the
        // user is choosing the destination.
        match cx.save_file(dialog, move |app, result, cx| {
            app.media.save_dialog = None;
            match result {
                Ok(Some(path)) => app.start_capture(token, path, cx),
                Err(e) => app.error = Some(e.to_string()),
                _ => {}
            }
        }) {
            Ok(t) => self.media.save_dialog = Some(t),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn start_capture(&mut self, token: Arc<()>, mut path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.media.job.is_some() {
            return;
        }
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| Arc::ptr_eq(&t.work.charts.document.token, &token) && t.connected)
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("mcap");
        }
        match Job::start(tab, path) {
            Ok(job) => {
                self.media.job = Some(job);
                self.media.saved = None;
                self.monitor(cx);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn monitor(&mut self, cx: &mut Context<'_, Self>) {
        self.media.monitor = Some(cx.spawn(
            rxui::sleep(Duration::from_millis(100)),
            |app, _, cx| {
                if app.media.job.as_ref().is_some_and(Job::finished) {
                    let mut job = app.media.job.take().expect("completed job");
                    match job.join() {
                        Ok(s) => {
                            app.media.saved = Some(format!(
                                "Saved {}   ·   {} samples   ·   {} missing",
                                job.path.display(),
                                s.samples,
                                s.missing
                            ))
                        }
                        Err(e) => app.error = Some(e),
                    }
                    app.media.monitor = None;
                } else if app.media.job.is_some() {
                    app.monitor(cx);
                }
            },
        ));
    }

    pub fn load_recording(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.opening.is_some() {
            return;
        }
        self.error = None;
        self.opening = Some(cx.spawn_blocking(
            move || Playback::open(&path),
            |app, result, _| {
                app.opening = None;
                match result.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(file) => {
                        app.analysis = None;
                        app.dashboard.offline = None;
                        app.media.selected = Some(app.media.files.len());
                        app.media.files.push(file);
                    }
                    Err(e) => app.error = Some(e),
                }
            },
        ));
    }

    pub fn playback(&mut self) -> &mut Playback {
        &mut self.media.files[self
            .media
            .selected
            .expect("replay controls belong to a file")]
    }
}

pub struct Track {
    pub stream: usize,
    pub name: String,
    pub label: String,
    origin: Option<ElfNames>,
    pub descriptor: Descriptor,
    pub selection: Vec<Selector>,
    cache: std::cell::RefCell<Option<(Window, Snapshot)>>,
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

/// Most observations read by one search for a state change.
const SEARCH: usize = 50_000;

#[derive(Debug, PartialEq)]
pub enum Search {
    /// First sample of the new value.
    Found(u64),
    /// No change up to here. Continue from this source time.
    Partial(u64),
    End,
}

pub enum Step {
    Previous,
    Next,
}

pub struct Playback {
    pub run: Run,
    pub name: String,
    pub path: PathBuf,
    pub recording: Arc<Recording>,
    pub tracks: Vec<Track>,
    pub by_stream: Arc<[Vec<usize>]>,
    pub sha256: String,
    pub search: String,
    pub charts: Charts,
    pub speed: f64,
    pub span: u64,
    pub looping: bool,
    pub begin: u64,
    pub end: u64,
    anchor: u64,
    started: Option<Instant>,
}

// Hash the same bytes the decoder sees. A file can be replaced or moved
// between opening a replay tab and comparing a trace from that tab.
fn decode(path: &Path) -> Result<(Recording, String), String> {
    use sha2::{Digest, Sha256};
    use std::io::{self, BufReader, Read};
    struct Reader(std::fs::File, Sha256);
    impl Read for Reader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.update(&buf[..n]);
            Ok(n)
        }
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = Reader(file, Sha256::new());
    let recording =
        Recording::from_reader(BufReader::new(&mut reader)).map_err(|e| e.to_string())?;
    // The decoder may finish before the end of the MCAP summary.
    io::copy(&mut reader, &mut io::sink()).map_err(|e| e.to_string())?;
    Ok((recording, verlet_core::elf::hex(&reader.1.finalize())))
}

impl Playback {
    pub fn open(path: &Path) -> Result<Self, String> {
        let (recording, sha256) = decode(path)?;
        let mut by_stream = vec![vec![]; recording.streams().len()];
        for (index, event) in recording.seek(0).iter().enumerate() {
            by_stream[event.stream].push(index);
        }
        static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);
        let run = Run::Recording(NEXT_CAPTURE.fetch_add(1, Ordering::Relaxed));
        Self::from_recording(path, run, Arc::new(recording), by_stream.into(), sha256)
    }

    pub fn another_view(&self) -> Result<Self, String> {
        Self::from_recording(
            &self.path,
            self.run,
            self.recording.clone(),
            self.by_stream.clone(),
            self.sha256.clone(),
        )
    }

    fn from_recording(
        path: &Path,
        run: Run,
        recording: Arc<Recording>,
        by_stream: Arc<[Vec<usize>]>,
        sha256: String,
    ) -> Result<Self, String> {
        let mut tracks = vec![];
        let mut budget = 4096;
        for (index, s) in recording.streams().iter().enumerate() {
            let mut name = s.path.clone();
            for step in &s.selection {
                if matches!(step, Selector::Field(_)) {
                    name.push('.');
                }
                name.push_str(&step.to_string());
            }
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
        let end = recording.duration_us();
        let span = end.clamp(100_000, 5_000_000);
        let anchor = recording.seek(0).first().map_or(0, |e| e.elapsed_us);
        let mut playback = Self {
            run,
            path: path.to_owned(),
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            recording,
            tracks,
            by_stream,
            sha256,
            charts: Charts::default(),
            search: String::new(),
            speed: 1.,
            span,
            looping: false,
            begin: 0,
            end,
            anchor,
            started: None,
        };
        playback.charts =
            Charts::new((0..playback.tracks.len().min(2)).map(|i| playback.source(i)));
        playback.charts.document.dock = crate::docking::Panels::new(crate::docking::Mode::Replay);
        Ok(playback)
    }

    pub fn source(&self, i: usize) -> Source {
        let t = &self.tracks[i];
        Source {
            id: SignalId::Raw(i),
            clock: self.recording.streams()[t.stream].clock,
            unit: t.descriptor.unit.clone(),
        }
    }

    pub fn release_hidden(&self) {
        for (i, t) in self.tracks.iter().enumerate() {
            if t.cache.borrow().is_some() && !self.charts.visible(SignalId::Raw(i)) {
                t.cache.take();
            }
        }
    }

    pub fn position(&self, now: Instant) -> u64 {
        let Some(start) = self.started else {
            return self.anchor;
        };
        let pos = self.anchor.saturating_add(
            (now.saturating_duration_since(start).as_secs_f64() * 1e6 * self.speed) as u64,
        );
        if self.looping && self.end > self.begin && pos >= self.end {
            self.begin + (pos - self.begin) % (self.end - self.begin)
        } else {
            pos.min(self.recording.duration_us())
        }
    }
    pub fn playing(&self, now: Instant) -> bool {
        self.started.is_some() && self.position(now) < self.recording.duration_us()
    }
    pub fn seek(&mut self, us: u64) {
        self.charts.invalidate();
        self.charts.selection = None;
        self.charts.cursor = None;
        self.charts.pinned = None;
        self.anchor = us.min(self.recording.duration_us());
        self.started = None;
    }
    pub fn toggle(&mut self, now: Instant) {
        let playing = self.playing(now);
        self.seek(self.position(now));
        if !playing && self.recording.duration_us() > 0 {
            if self.looping && (self.anchor >= self.end || self.anchor < self.begin) {
                self.anchor = self.begin;
            } else if self.anchor == self.recording.duration_us() {
                self.anchor = 0;
            }
            self.started = Some(now);
        }
    }
    pub fn change_speed(&mut self, speed: f64, now: Instant) {
        let playing = self.playing(now);
        self.anchor = self.position(now);
        self.started = None;
        self.speed = speed;
        if playing {
            self.started = Some(now);
        }
    }
    pub fn step(&mut self, direction: Step, now: Instant) {
        let pos = self.position(now);
        let all = self.recording.seek(0);
        let us = if matches!(direction, Step::Next) {
            self.recording
                .seek(pos.saturating_add(1))
                .first()
                .map_or(self.recording.duration_us(), |e| e.elapsed_us)
        } else {
            all[..all.partition_point(|e| e.elapsed_us < pos)]
                .last()
                .map_or(0, |e| e.elapsed_us)
        };
        self.seek(us);
    }

    // Align streams in the same source domain. The file timeline uses
    // receipt time, so no offset between target and host clocks is assumed.
    pub fn window(&self, clock: ClockSource, pos: u64) -> (Window, Option<u64>) {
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
            .saturating_sub(self.span / 2)
            .min(last.saturating_sub(self.span))
            .max(first.min(last));
        (
            Window {
                start,
                span: self.span,
            },
            current,
        )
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

    pub fn track_range(&self, track: &Track, window: Window) -> std::ops::Range<usize> {
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let start = indices.partition_point(|&i| all[i].observation.time_us() < window.start);
        let end = indices.partition_point(|&i| all[i].observation.time_us() <= window.at(1.));
        start..end
    }

    fn project(&self, track: &Track, window: Window, bracket: bool) -> Snapshot {
        let indices = &self.by_stream[track.stream];
        let std::ops::Range { start, end } = self.track_range(track, window);
        let pad = usize::from(bracket);
        let indices = &indices
            [start.saturating_sub(pad)..(end + pad).min(indices.len()).min(start + LIMIT + pad)];
        project(&self.recording, indices, &track.selection)
    }

    /// Find a state change beyond the visible window.
    pub fn find_change(&self, i: usize, from: u64, forward: bool) -> Search {
        let track = &self.tracks[i];
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let at = |i: usize| all[indices[i]].observation.time_us();
        // Overlap one observation. A change needs its preceding sample.
        let (start, end) = if forward {
            let next = indices.partition_point(|&i| all[i].observation.time_us() <= from);
            let end = (next + SEARCH).min(indices.len());
            (next.saturating_sub(1), end)
        } else {
            let end = indices.partition_point(|&i| all[i].observation.time_us() < from);
            (end.saturating_sub(SEARCH), end)
        };
        let data = project(&self.recording, &indices[start..end], &track.selection);
        if let Some(us) = Timeline::new(&data.events).change(from, forward) {
            Search::Found(us)
        } else if forward && end < indices.len() {
            Search::Partial(at(end - 1))
        } else if !forward && start > 0 {
            Search::Partial(at(start + 1))
        } else {
            Search::End
        }
    }

    /// Pause where the recorder received an observation at this source time.
    pub fn seek_source(&mut self, i: usize, us: u64) {
        let all = self.recording.seek(0);
        let indices = &self.by_stream[self.tracks[i].stream];
        let next = indices.partition_point(|&j| all[j].observation.time_us() < us);
        if let Some(&j) = indices.get(next).or(indices.last()) {
            self.seek(all[j].elapsed_us);
        }
    }

    pub fn calculation(&self, i: usize, pos: u64) -> crate::charts::Frame {
        let track = &self.tracks[i];
        let (window, _) = self.window(self.recording.streams()[track.stream].clock, pos);
        let all = self.recording.seek(0);
        let indices = &self.by_stream[track.stream];
        let start = indices.partition_point(|&j| all[j].observation.time_us() < window.start);
        let end = indices
            .partition_point(|&j| all[j].observation.time_us() <= window.at(1.))
            .min(start + LIMIT);
        // Keep a neighbour for cursor snapping when it fits. Earlier points
        // warm up nested windows and deltas on the worker after a seek.
        let stop = (end + 1).min(indices.len()).min(start + LIMIT);
        let first = stop.saturating_sub(LIMIT);
        crate::charts::Frame::Replay(Projection {
            domain: Domain {
                run: self.run,
                clock: self.recording.streams()[track.stream].clock,
            },
            recording: self.recording.clone(),
            by_stream: self.by_stream.clone(),
            stream: track.stream,
            selection: track.selection.clone(),
            range: first..stop,
            visible: start.saturating_sub(first + 1)..stop - first,
        })
    }
}

#[derive(Clone)]
pub struct Projection {
    pub domain: Domain,
    recording: Arc<Recording>,
    by_stream: Arc<[Vec<usize>]>,
    stream: usize,
    selection: Vec<Selector>,
    range: std::ops::Range<usize>,
    visible: std::ops::Range<usize>,
}

impl PartialEq for Projection {
    fn eq(&self, other: &Self) -> bool {
        self.domain == other.domain
            && self.stream == other.stream
            && self.selection == other.selection
            && self.range == other.range
            && self.visible == other.visible
    }
}

impl Projection {
    pub fn read(&self) -> (Snapshot, std::ops::Range<usize>) {
        let indices = &self.by_stream[self.stream];
        let all = self.recording.seek(0);
        let timestamp = |i: usize| all[indices[i]].observation.time_us();
        let mut data = project(
            &self.recording,
            &indices[self.range.clone()],
            &self.selection,
        );
        data.before_us = self.range.start.checked_sub(1).map(timestamp);
        data.end = if self.range.end < indices.len() {
            End::Next(timestamp(self.range.end))
        } else if let Some((code, message)) = &self.recording.streams()[self.stream].failure {
            End::Failed(format!("{code}: {message}").into())
        } else {
            End::Drained
        };
        (data, self.visible.clone())
    }
}

fn project_event(event: &WatchEvent, selection: &[Selector]) -> WatchEvent {
    event
        .select(selection)
        .expect("track selection validated against the recording")
}

fn project(recording: &Recording, indices: &[usize], selection: &[Selector]) -> Snapshot {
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
