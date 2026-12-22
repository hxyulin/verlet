//! One single-shot trigger per live tab. The tab keeps its last capture until
//! the trigger is armed again, cleared or the tab closes. Workspace files
//! store none of this.
use crate::{
    acquire::{Acquisition, Job, Outcome, Span, Status},
    model::{Index, Row, Snapshot, Workspace},
    reader::{Pump, WINDOW_US},
    trigger::{Bound, Edge, Hit, Slope},
};
use std::sync::{Arc, Mutex};
use verlet_core::{ScalarType, Type};
use verlet_desktop::derived::End;

/// The shortest window a live chart shows.
const MIN_SPAN: u64 = 100_000;

/// What the operator entered. It is checked against the watch when armed.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub node: Index,
    pub slope: Slope,
    /// Level, hysteresis, then the time before and after in milliseconds.
    pub fields: [String; 4],
    pub error: Option<String>,
}

impl Draft {
    pub fn new(node: Index) -> Self {
        Self {
            node,
            slope: Slope::Rising,
            fields: [String::new(), String::new(), "200".into(), "800".into()],
            error: None,
        }
    }
}

#[derive(Default)]
pub struct Scope {
    /// The open form.
    pub draft: Option<Draft>,
    /// The settings last armed, for Rearm and Edit.
    pub last: Option<Draft>,
    job: Option<Arc<Mutex<Job>>>,
    // Node indices survive a rate or binding change. Keep the reader identity too.
    readers: Vec<(Index, Arc<()>)>,
    pub capture: Option<(Hit, Acquisition)>,
    /// The tab is frozen on the capture.
    pub shown: bool,
    /// The span before the capture was shown and the one that replaced it.
    restore: Option<[u64; 2]>,
    /// Why the last trigger ended without a capture.
    pub note: Option<&'static str>,
}

impl Scope {
    pub fn status(&self) -> Option<Status> {
        let job = self.job.as_ref()?;
        Some(job.lock().expect("trigger job poisoned").status())
    }
}

pub fn micros(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    text.parse()
        .ok()
        .filter(|ms: &f64| ms.is_finite() && *ms >= 0.)
        .map(|ms| (ms * 1000.).round() as u64)
        .ok_or_else(|| "Enter the times before and after in milliseconds.".into())
}

impl Workspace {
    /// A bool has one possible level, so its form has no threshold fields.
    pub fn digital(&self, node: Index) -> bool {
        self.nodes[node]
            .signal
            .as_ref()
            .is_some_and(|s| matches!(s.descriptor.ty, Type::Scalar(ScalarType::Bool)))
    }

    pub(crate) fn plan(&self, draft: &Draft) -> Result<(Edge, Span), String> {
        let row = self
            .row(draft.node)
            .filter(|r| r.running())
            .ok_or("Watch this signal before arming a trigger.")?;
        let [level, hysteresis, before, after] = &draft.fields;
        let edge = if self.digital(draft.node) {
            Edge::digital(draft.slope)
        } else {
            let level = Bound::parse(level).ok_or("Enter a finite level.")?;
            let hysteresis = if hysteresis.trim().is_empty() {
                Bound::Integer(0)
            } else {
                Bound::parse(hysteresis).ok_or("Enter a finite hysteresis or leave it blank.")?
            };
            Edge::new(draft.slope, level, hysteresis)?
        };
        let span = Span::new(micros(before)?, micros(after)?)?;
        for trace in self
            .rows
            .iter()
            .filter(|r| r.running() && r.clock == row.clock)
        {
            span.fit(trace.options.rate_hz)?;
        }
        Ok((edge, span))
    }

    /// Arm on the readers this tab already has. The capture takes every
    /// running watch on the source's clock. No watch is added or retuned.
    pub fn arm(&mut self, mut draft: Draft, pump: &Pump) -> Result<(), String> {
        let (edge, span) = self.plan(&draft)?;
        let source = self.row(draft.node).expect("planned row");
        let clock = source.clock;
        let mut readers = Vec::new();
        let mut tap = |row: &Row| {
            let buffer = row.buffer()?;
            readers.push((row.node, row.live.generation.clone()));
            Some((row.node, Arc::downgrade(buffer)))
        };
        let source = tap(source).expect("running row");
        let others = self
            .rows
            .iter()
            .filter(|r| r.node != draft.node && r.clock == clock)
            .filter_map(tap)
            .collect();
        let job = Job::armed(edge, span, clock, source, others);
        let job = Arc::new(Mutex::new(job));
        pump.capture(&job)?;
        if self.trigger.shown {
            self.follow();
        }
        draft.error = None;
        *self.trigger = Scope {
            last: Some(draft),
            job: Some(job),
            readers,
            ..Default::default()
        };
        Ok(())
    }

    /// Disarm, or settle a running capture with what has arrived.
    pub fn stop_trigger(&mut self) {
        let Some(job) = self.trigger.job.take() else {
            return;
        };
        let outcome = {
            let mut job = job.lock().expect("trigger job poisoned");
            job.stop();
            job.take()
        };
        if let Some(Outcome::Captured(hit, capture)) = outcome {
            self.keep(hit, capture);
        }
    }

    pub fn clear_trigger(&mut self) {
        if self.trigger.shown {
            self.follow();
        }
        *self.trigger = Scope::default();
    }

    /// Collect a finished job. Call for background tabs too.
    pub fn settle_trigger(&mut self) {
        let Some(job) = &self.trigger.job else {
            return;
        };
        let Some(outcome) = job.lock().expect("trigger job poisoned").take() else {
            return;
        };
        self.trigger.job = None;
        match outcome {
            Outcome::Stopped(reason) => self.trigger.note = Some(reason),
            Outcome::Captured(hit, capture) => self.keep(hit, capture),
        }
    }

    // An operator who froze the view keeps it. The strip offers the capture.
    fn keep(&mut self, hit: Hit, capture: Acquisition) {
        self.trigger.capture = Some((hit, capture));
        if !self.frozen {
            self.show_capture();
        }
    }

    /// Freeze the tab on the capture and mark the trigger sample.
    pub fn show_capture(&mut self) {
        let Some((_, capture)) = &mut self.trigger.capture else {
            return;
        };
        for (node, generation) in &self.trigger.readers {
            if self
                .rows
                .iter()
                .any(|r| r.node == *node && Arc::ptr_eq(&r.live.generation, generation))
            {
                continue;
            }
            if self.trigger.last.as_ref().is_some_and(|d| d.node == *node) {
                self.trigger.capture = None;
                self.trigger.note = Some("The trigger watch changed. Rearm to capture again.");
                return;
            }
            if let Some(trace) = capture.traces.iter_mut().find(|t| t.node == *node) {
                trace.tail = crate::acquire::Tail::Replaced;
                trace.snapshot = Snapshot::new(Arc::default());
                trace.snapshot.end = End::Frozen;
            }
        }
        let anchor = capture.anchor;
        let end = capture.end_us;
        let span = (end - capture.start_us).clamp(MIN_SPAN, WINDOW_US);
        let frames: Vec<_> = capture
            .traces
            .iter()
            .map(|t| (t.node, t.snapshot.clone()))
            .collect();
        self.freeze();
        // The window can pan back by one history at most. A watch that
        // joined later and has run past that would pull it off the capture.
        let reach = end.saturating_add(WINDOW_US - span);
        for row in self.rows.iter_mut().filter(|r| r.clock == anchor.clock) {
            // A watch rebound to the other clock since then keeps its own view.
            if let Some((_, snapshot)) = frames.iter().find(|(node, _)| *node == row.node) {
                row.frozen = Some(snapshot.clone());
            } else if row.visible().latest().is_some_and(|us| us > reach) {
                let mut empty = Snapshot::new(Arc::default());
                empty.end = End::Frozen;
                row.frozen = Some(empty);
            }
        }
        let previous = self
            .trigger
            .restore
            .map_or(self.span, |[previous, _]| previous);
        self.trigger.restore = Some([previous, span]);
        self.span = span;
        self.host_offset = 0;
        self.target_offset = 0;
        // A watch outside the capture can end later. Keep the window on the capture.
        let latest = self.latest(anchor.clock).unwrap_or(end);
        self.pan(anchor.clock, latest, latest.saturating_sub(end));
        self.charts.cursor = None;
        self.charts.selection = None;
        self.charts.pinned = Some((anchor.clock, anchor.time_us));
        self.charts.invalidate();
        self.dragging = None;
        self.trigger.shown = true;
    }

    pub(super) fn restore_span(&mut self) {
        self.trigger.shown = false;
        if let Some([previous, applied]) = self.trigger.restore.take()
            && self.span == applied
        {
            self.span = previous;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Desk, Tab,
        acquire::{Anchor, Tail},
        tests::{demo_desk, until},
    };
    use std::time::{Duration, Instant};
    use verlet_core::{ClockSource, Sample, Value, WatchEvent, WatchOptions};

    const TARGET: ClockSource = ClockSource::Target;

    fn rising(node: Index, level: &str) -> Draft {
        Draft {
            fields: [level.into(), "0.5".into(), "100".into(), "150".into()],
            ..Draft::new(node)
        }
    }

    /// The demo speed crosses 10 rad/s upward once every two seconds.
    fn wait(desk: &mut Desk, done: impl Fn(&Desk) -> bool) {
        let start = Instant::now();
        loop {
            desk.refresh();
            if done(desk) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(6), "trigger timeout");
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn ready() -> (Desk, Index) {
        let mut desk = demo_desk();
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        let speed = desk.tabs[0].work.rows[0].node;
        (desk, speed)
    }

    #[test]
    fn single_shot_freezes_on_the_capture_and_marks_the_trigger() {
        let (mut desk, speed) = ready();
        let rows = desk.tabs[0].work.rows.len();
        let options: Vec<_> = desk.tabs[0]
            .work
            .rows
            .iter()
            .map(|r| r.options.clone())
            .collect();
        desk.tabs[0]
            .work
            .arm(rising(speed, "10"), &desk.pump)
            .unwrap();
        assert!(matches!(
            desk.tabs[0].work.trigger.status(),
            Some(Status::Armed)
        ));
        assert!(!desk.tabs[0].work.frozen);
        wait(&mut desk, |d| d.tabs[0].work.trigger.capture.is_some());

        let w = &mut desk.tabs[0].work;
        let (hit, capture) = w.trigger.capture.as_ref().unwrap();
        assert!(hit.previous.value.number(0).unwrap() < 10.);
        assert!(hit.sample.value.number(0).unwrap() >= 10.);
        assert_eq!(hit.previous.sequence + 1, hit.sample.sequence);
        let at = hit.sample.time_us;
        assert_eq!(
            capture.anchor,
            Anchor {
                clock: TARGET,
                time_us: at
            }
        );
        assert_eq!(
            (capture.start_us, capture.end_us),
            (at - 100_000, at + 150_000)
        );
        // Both demo watches share the telemetry clock. No watch was added,
        // retuned or stopped.
        assert_eq!(capture.traces.len(), rows);
        assert_eq!(w.rows.len(), rows);
        for (row, options) in w.rows.iter().zip(&options) {
            assert!(row.running());
            assert_eq!(&row.options, options);
            let trace = capture.traces.iter().find(|t| t.node == row.node).unwrap();
            assert_eq!((trace.covered, &trace.tail), (true, &Tail::Complete));
            assert_eq!(trace.problem(), None);
            let events = &trace.snapshot.events;
            assert!(events.len() >= 2 && events.len() <= 26);
            assert!(
                events
                    .iter()
                    .map(WatchEvent::time_us)
                    .all(|us| us >= capture.start_us && us <= capture.end_us)
            );
            assert!(Arc::ptr_eq(&row.visible().events, events));
        }
        assert!(w.frozen && w.trigger.shown && w.trigger.status().is_none());
        assert_eq!(w.charts.pinned, Some((TARGET, at)));
        assert_eq!(w.span, 250_000);
        let window = crate::plot::Window::new(w.latest(TARGET).unwrap(), w.span, w.offset(TARGET));
        assert!(window.contains(at) && window.at(1.) <= capture.end_us);

        // Live resumes with the earlier span and keeps the capture.
        w.toggle_freeze();
        w.settle_trigger();
        assert!(!w.frozen && !w.trigger.shown);
        assert_eq!((w.span, w.charts.pinned), (5_000_000, None));
        // A watch that joined after the capture and ran on for longer than
        // one history must not pull the window off the capture.
        let mode = w
            .nodes
            .iter()
            .position(|n| n.path == "drive.status.mode")
            .unwrap();
        let telemetry = WatchOptions::new(100).binding("telemetry".parse().unwrap());
        w.watch(mode, telemetry, false, &desk.pump).unwrap();
        w.rows.last_mut().unwrap().live = Snapshot::new(Arc::new([WatchEvent::Sample(Sample {
            sequence: 0,
            time_us: at + 20_000_000,
            value: Value::U8(1),
        })]));
        w.show_capture();
        assert!(w.frozen && w.trigger.shown);
        assert_eq!((w.span, w.charts.pinned), (250_000, Some((TARGET, at))));
        assert!(w.row(mode).unwrap().visible().events.is_empty());
        let window = crate::plot::Window::new(w.latest(TARGET).unwrap(), w.span, w.offset(TARGET));
        assert!(window.contains(at));

        // Rearming resumes live data and needs a new approach.
        let last = w.trigger.last.clone().unwrap();
        desk.tabs[0].work.arm(last, &desk.pump).unwrap();
        let w = &mut desk.tabs[0].work;
        assert!(!w.frozen && w.trigger.capture.is_none());
        assert_eq!(w.span, 5_000_000);
        assert!(matches!(w.trigger.status(), Some(Status::Armed)));
        w.stop_trigger();
        assert!(w.trigger.status().is_none() && w.trigger.note.is_none());
        assert!(w.trigger.last.is_some() && !w.frozen);
    }

    #[test]
    fn background_tab_captures_and_an_operator_freeze_is_kept() {
        let (mut desk, speed) = ready();
        let session = desk.tabs[0].work.session.clone();
        desk.tabs.push(Tab::new(session, &desk.pump).unwrap());
        desk.current = 1;
        until(&mut desk, |w| {
            w.rows.iter().all(|r| r.live.latest().is_some())
        });
        desk.tabs[1].work.freeze();
        let held = desk.tabs[1].work.rows[0].visible().events.clone();
        for tab in &mut desk.tabs {
            tab.work.arm(rising(speed, "10"), &desk.pump).unwrap();
        }
        wait(&mut desk, |d| {
            d.tabs.iter().all(|t| t.work.trigger.capture.is_some())
        });
        // Only the selected tab refreshes its rows. The other one still
        // froze on its capture.
        let background = &desk.tabs[0].work;
        let (hit, capture) = background.trigger.capture.as_ref().unwrap();
        assert!(background.frozen && background.trigger.shown);
        assert_eq!(background.charts.pinned, Some((TARGET, hit.sample.time_us)));
        assert!(Arc::ptr_eq(
            &background.rows[0].visible().events,
            &capture.traces[0].snapshot.events
        ));

        let front = &mut desk.tabs[1].work;
        assert!(front.frozen && !front.trigger.shown);
        assert!(Arc::ptr_eq(&front.rows[0].visible().events, &held));
        assert_eq!((front.charts.pinned, front.span), (None, 5_000_000));
        front.show_capture();
        let (hit, capture) = front.trigger.capture.as_ref().unwrap();
        assert_eq!(front.charts.pinned, Some((TARGET, hit.sample.time_us)));
        assert!(Arc::ptr_eq(
            &front.rows[0].visible().events,
            &capture.traces[0].snapshot.events
        ));
        front.clear_trigger();
        assert!(!front.frozen && front.trigger.capture.is_none());
        assert_eq!(front.span, 5_000_000);
    }

    #[test]
    fn a_replaced_watch_or_an_ended_stream_stops_the_trigger() {
        let (mut desk, speed) = ready();
        // The demo never reaches this level.
        desk.tabs[0]
            .work
            .arm(rising(speed, "1000"), &desk.pump)
            .unwrap();
        let faster = WatchOptions::new(200).binding("telemetry".parse().unwrap());
        desk.tabs[0]
            .work
            .watch(speed, faster, false, &desk.pump)
            .unwrap();
        wait(&mut desk, |d| d.tabs[0].work.trigger.note.is_some());
        let w = &desk.tabs[0].work;
        assert_eq!(w.trigger.note, Some("The trigger watch stopped."));
        assert!(w.trigger.status().is_none() && w.trigger.capture.is_none());
        assert!(!w.frozen);

        // The same settings arm on the new reader.
        let last = w.trigger.last.clone().unwrap();
        desk.tabs[0].work.arm(last, &desk.pump).unwrap();
        assert!(desk.tabs[0].work.trigger.note.is_none());
        let id = desk.tabs[0].work.id;
        desk.disconnect(id);
        wait(&mut desk, |d| d.tabs[0].work.trigger.note.is_some());
        assert_eq!(
            desk.tabs[0].work.trigger.note,
            Some("The stream ended before the trigger.")
        );
    }

    #[test]
    fn arming_checks_the_form_against_the_watch() {
        let (mut desk, speed) = ready();
        let Desk { tabs, pump, .. } = &mut desk;
        let w = &mut tabs[0].work;
        let mut check = |fields: [&str; 4], expected: &str| {
            let draft = Draft {
                fields: fields.map(String::from),
                ..Draft::new(speed)
            };
            assert_eq!(w.arm(draft, pump).unwrap_err(), expected);
            assert!(w.trigger.status().is_none() && w.trigger.last.is_none());
        };
        check(["", "", "100", "100"], "Enter a finite level.");
        check(["nan", "", "100", "100"], "Enter a finite level.");
        check(
            ["10", "x", "100", "100"],
            "Enter a finite hysteresis or leave it blank.",
        );
        check(
            ["10", "-1", "100", "100"],
            "Hysteresis must be nonnegative.",
        );
        check(
            ["10", "", "-1", "100"],
            "Enter the times before and after in milliseconds.",
        );
        check(
            ["10", "", "", ""],
            "Before plus after must be more than 0 and at most 10000 ms.",
        );
        check(
            ["10", "", "9000", "1000.001"],
            "Before plus after must be more than 0 and at most 10000 ms.",
        );
        check(
            ["10", "", "1e300", "1e300"],
            "Before plus after must be more than 0 and at most 10000 ms.",
        );
        let unwatched = w
            .nodes
            .iter()
            .position(|n| n.path == "drive.status.enabled")
            .unwrap();
        assert_eq!(
            w.arm(Draft::new(unwatched), pump).unwrap_err(),
            "Watch this signal before arming a trigger."
        );

        // A bool needs no level. A blank hysteresis is zero.
        let telemetry = WatchOptions::new(100).binding("telemetry".parse().unwrap());
        w.watch(unwatched, telemetry, false, pump).unwrap();
        assert!(w.digital(unwatched) && !w.digital(speed));
        w.arm(Draft::new(unwatched), pump).unwrap();
        w.arm(
            Draft {
                fields: ["10".into(), String::new(), "9000".into(), "1000".into()],
                ..Draft::new(speed)
            },
            pump,
        )
        .unwrap();
        assert!(matches!(w.trigger.status(), Some(Status::Armed)));
        w.clear_trigger();
        assert!(w.trigger.status().is_none() && w.trigger.last.is_none());
    }
}
