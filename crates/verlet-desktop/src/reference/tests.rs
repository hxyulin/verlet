use super::*;
use crate::{Desk, history::History, plot::Window};
use std::time::{Duration, Instant};
use verlet_core::{MockTarget, Runtime, Selector, Session, Watch, demo::tuning_target};

/// The six evidence fields at 100 Hz on the mock's manual clock.
struct Rig {
    target: MockTarget,
    session: Session,
    watches: Vec<Watch>,
    fields: Vec<Vec<WatchEvent>>,
}

impl Rig {
    fn new() -> Self {
        let target = tuning_target().unwrap();
        let session = target.open().unwrap();
        let watches: Vec<_> = [RESPONSE, COMMAND, MARKER, GAINS[0].1, GAINS[1].1, CHANGED]
            .iter()
            .map(|path| {
                let field = path.rsplit('.').next().unwrap();
                session
                    .watch_selected(
                        &"motor.state".parse().unwrap(),
                        &[Selector::Field(field.into())],
                        100,
                    )
                    .unwrap()
            })
            .collect();
        Self {
            fields: vec![Vec::new(); watches.len()],
            target,
            session,
            watches,
        }
    }

    fn run_to(&mut self, us: u64) {
        while self.target.time_us().unwrap() < us {
            self.target.sample_due();
            for (watch, events) in self.watches.iter_mut().zip(&mut self.fields) {
                while let Some(event) = watch.poll().unwrap() {
                    events.push(event);
                }
            }
            self.target.advance_us(10_000).unwrap();
        }
    }

    fn set_kp(&self, kp: f32) {
        let id = "motor.config".parse().unwrap();
        let Value::Record(mut config) = self.session.read(&id).unwrap().value else {
            panic!()
        };
        config.insert("kp".into(), Value::F32(kp));
        self.session.write(&id, Value::Record(config)).unwrap();
    }

    /// What the rows would show after the live history aged out `from_us`.
    fn inputs(&self, from_us: u64) -> Vec<Snapshot> {
        self.fields
            .iter()
            .map(|events| {
                let kept: Vec<_> = events
                    .iter()
                    .filter(|e| e.time_us() >= from_us)
                    .cloned()
                    .collect();
                Snapshot::new(kept.into())
            })
            .collect()
    }
}

fn times(history: &Snapshot) -> Vec<u64> {
    history.events.iter().map(WatchEvent::time_us).collect()
}

#[test]
fn the_reference_repeats_from_every_observed_start() {
    let mut rig = Rig::new();
    rig.run_to(7_600_000);
    let plain = Found::build(&rig.inputs(0), None);
    assert!(plain.overlay.is_empty());
    let pinned = trials(&rig.inputs(0))[1].clone();
    assert_eq!(plain.latest.as_ref().unwrap().marker, 4);

    let found = Found::build(&rig.inputs(0), Some(&pinned));
    let [history] = &found.overlay[..] else {
        panic!("contiguous trials share one history")
    };
    let at = times(history);
    // Nothing before the first observed start. Four whole copies follow,
    // then one that keeps pace with the trial in progress.
    assert_eq!(at.len(), 4 * 150 + 10);
    assert_eq!(at[0], 1_500_000);
    assert_eq!(*at.last().unwrap(), 7_590_000);
    assert!(at.windows(2).all(|w| w[1] == w[0] + 10_000));
    for start in [1_500_000, 3_000_000, 4_500_000, 6_000_000] {
        let index = at.iter().position(|&us| us == start + 460_000).unwrap();
        let WatchEvent::Sample(sample) = &history.events[index] else {
            panic!()
        };
        let Value::F32(value) = sample.value else {
            panic!()
        };
        assert_eq!(
            f64::from(value),
            pinned.metrics(1_490_000).peak.unwrap().value
        );
    }
    // The plot reads it like any watch history.
    let data = History::Raw(history.clone());
    let drawn = crate::plot::visible(&data, Window::new(7_590_000, 5_000_000, 0));
    assert_eq!(drawn.len(), 501);

    // A shorter trial cuts its copy at the next start. Here the marker moves early.
    let mut inputs = rig.fields.clone();
    for event in &mut inputs[2][400..450] {
        let WatchEvent::Sample(sample) = event else {
            panic!()
        };
        sample.value = Value::U32(3);
    }
    let inputs: Vec<_> = inputs
        .into_iter()
        .map(|e| Snapshot::new(e.into()))
        .collect();
    let found = Found::build(&inputs, Some(&pinned));
    let at = times(&found.overlay[0]);
    assert!(at.contains(&3_990_000) && at.contains(&4_000_000));
    assert_eq!(at.iter().filter(|&&us| us < 4_000_000).count(), 150 + 100);

    // After lost samples hide a start, the copies resume in a second history.
    let mut inputs = rig.fields.clone();
    for events in &mut inputs {
        events.remove(450);
    }
    let inputs: Vec<_> = inputs
        .into_iter()
        .map(|e| Snapshot::new(e.into()))
        .collect();
    let found = Found::build(&inputs, Some(&pinned));
    let starts: Vec<_> = found.overlay.iter().map(|h| times(h)[0]).collect();
    assert_eq!(starts, [1_500_000, 6_000_000]);
    assert_eq!(trials(&inputs)[3].uncertainty_us, None);
}

#[test]
fn a_pinned_trial_outlives_its_history_and_skips_mixed_gains() {
    let mut rig = Rig::new();
    rig.run_to(3_200_000);
    let pinned = Found::build(&rig.inputs(0), None).latest.unwrap();
    assert_eq!((pinned.marker, &pinned.gains[..]), (1, &[0.5, 10.][..]));

    rig.set_kp(1.8);
    rig.run_to(3_300_000);
    let found = Found::build(&rig.inputs(0), Some(&pinned));
    assert_eq!(found.latest.as_ref().unwrap().marker, 1);
    assert_eq!(found.skipped, Some((2, State::Mixed)));

    // The first comparison is the first whole trial computed by the new pair.
    rig.run_to(6_100_000);
    let found = Found::build(&rig.inputs(0), Some(&pinned));
    let latest = found.latest.clone().unwrap();
    assert_eq!((latest.marker, found.skipped), (3, None));
    assert_eq!(latest.gains, [f64::from(1.8f32), 10.]);
    let (window, equal) = pinned.shared_window(&latest);
    assert!(equal);
    let before = pinned.metrics(window).overshoot_percent.unwrap();
    let after = latest.metrics(window).overshoot_percent.unwrap();
    assert!((before - 15.31).abs() < 0.01 && (after - 0.46).abs() < 0.01);

    // Ten seconds later the rows no longer hold the pinned trial.
    rig.run_to(14_600_000);
    let aged = rig.inputs(4_600_000);
    assert!(aged[0].events[0].time_us() > pinned.start_us + pinned.duration_us());
    let found = Found::build(&aged, Some(&pinned));
    assert_eq!(pinned.points.len(), 150);
    assert_eq!(trials(&aged)[0].state, State::Partial);
    assert_eq!(found.latest.as_ref().unwrap().marker, 8);
    assert_eq!(times(&found.overlay[0])[0], 6_000_000);
}

// Use the speed watch to bound the number of simulated trials. The host
// deadline also catches a worker that has stopped producing samples.
fn wait_for_trial(desk: &mut Desk, ready: impl Fn(&crate::Workspace) -> bool) {
    let initial = desk.active().work.rows[0].live.total;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        desk.refresh();
        let work = &desk.active().work;
        if ready(work) {
            return;
        }
        let speed = &work.rows[0];
        let samples = speed.live.total - initial;
        assert!(
            samples < 6 * u64::from(speed.options.rate_hz) && Instant::now() < deadline,
            "trial timeout after {samples} samples"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_tune_tab_pins_from_its_watch_rows() {
    let runtime = std::sync::Arc::new(Runtime::new());
    let sid = runtime.attach_mock(tuning_target().unwrap()).unwrap();
    let session = runtime.client().open(sid).unwrap();
    let pump = crate::reader::Pump::new(|| true).unwrap();
    let mut desk = Desk::new(runtime, pump, Some(session)).unwrap();
    let work = &mut desk.active().work;
    // The evidence is watched but only speed and command are plotted.
    assert_eq!(work.rows.len(), 6);
    let plotted: usize = work.charts.list().iter().map(|c| c.traces.len()).sum();
    assert_eq!(plotted, 2);
    assert!(!Compare::pin(work));

    wait_for_trial(&mut desk, |work| {
        work.compare.found(work).unwrap().latest.is_some()
    });
    let work = &mut desk.active().work;
    assert!(Compare::pin(work));
    let pinned = work.compare.pinned().unwrap().clone();
    assert_eq!((pinned.state, pinned.points.len()), (State::Complete, 150));
    assert_eq!(pinned.gains, [0.5, 10.]);
    let found = work.compare.found(work).unwrap();
    assert!(!found.overlay.is_empty());
    // An unchanged view reuses its trials. A frozen view keeps them.
    assert!(Arc::ptr_eq(&found, &work.compare.found(work).unwrap()));
    work.freeze();
    std::thread::sleep(Duration::from_millis(60));
    desk.refresh();
    let work = &mut desk.active().work;
    let frozen = work.compare.found(work).unwrap();
    assert_eq!(frozen.latest, found.latest);

    // Capture a complete preceding trial plus the next rising edge. The
    // trigger pins a time, independently of the trial pinned for comparison.
    work.follow();
    let speed = work.compare.response().unwrap();
    let mut draft = crate::scope::Draft::new(speed);
    draft.fields = ["9", "0.5", "2000", "50"].map(String::from);
    desk.tabs[0].work.arm(draft, &desk.pump).unwrap();
    wait_for_trial(&mut desk, |w| w.trigger.shown);
    let work = &mut desk.tabs[0].work;
    let (_, capture) = work.trigger.capture.as_ref().unwrap();
    assert_eq!(capture.traces.len(), 6);
    assert_eq!(
        work.charts.pinned,
        Some((capture.anchor.clock, capture.anchor.time_us))
    );
    let comparison = work.compare.found(work).unwrap();
    assert!(comparison.latest.is_some() && !comparison.overlay.is_empty());
    assert!(Arc::ptr_eq(work.compare.pinned().unwrap(), &pinned));
    work.follow();
    assert_eq!(work.span, 5_000_000);
    assert!(!work.trigger.shown);
    work.compare.unpin();
    assert!(work.compare.found(work).unwrap().overlay.is_empty());

    // Showing an old capture cannot put its samples on a replacement reader.
    let faster = verlet_core::WatchOptions::new(200).binding("telemetry".parse().unwrap());
    work.watch(speed, faster, false, &desk.pump).unwrap();
    assert!(work.compare.found(work).is_none());
    work.show_capture();
    assert!(!work.frozen && work.trigger.capture.is_none() && work.trigger.note.is_some());

    // Without the evidence rows there is nothing to compare.
    let trial = work.slot_by_path(MARKER).unwrap();
    work.remove(trial);
    assert!(work.compare.found(work).is_none());
    let mut demo = crate::tests::demo_desk();
    let work = &demo.active().work;
    assert!(work.compare.found(work).is_none() && work.compare.response().is_none());
    assert_eq!(work.rows.len(), 2);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_pin_and_unpin_a_trial() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let runtime = std::sync::Arc::new(Runtime::new());
    let sid = runtime.attach_mock(tuning_target().unwrap()).unwrap();
    let session = runtime.client().open(sid).unwrap();
    let pump = crate::reader::Pump::new(|| true).unwrap();
    let desk = Desk::new(runtime, pump, Some(session)).unwrap();
    let latest = |desk: &mut Desk| {
        desk.refresh();
        let work = &desk.active().work;
        work.compare.found(work).unwrap().latest.clone()
    };
    let mut ui = TestUi::new(&graphics, [1180, 780], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    // Nothing is complete in the first three seconds.
    assert!(ui.semantics("pin-trial").unwrap().is_some());
    assert!(ui.semantics("unpin-trial").unwrap().is_none());
    ui.click("pin-trial").unwrap();
    assert!(ui.read(|d| d.tabs[0].work.compare.pinned().is_none()));
    let root = ui.entity().clone();
    let start = Instant::now();
    while ui
        .runtime()
        .update(|cx| root.update(cx, |desk, _| latest(desk)))
        .is_none()
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no complete trial"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    ui.render().unwrap();
    assert!(ui.click("pin-trial").unwrap());
    let pinned = ui
        .read(|d| d.tabs[0].work.compare.pinned().cloned())
        .unwrap();
    assert_eq!(pinned.state, State::Complete);
    ui.render().unwrap();
    // Every column fits the narrowest window.
    ui.resize([960, 660]);
    crate::tests::frame(&mut ui, "trials", [960, 660]);
    let strip = ui.element("trial-strip").unwrap().unwrap().bounds;
    let table = ui.element("trial-table").unwrap().unwrap().bounds;
    assert!(
        table.x + table.width <= strip.x + strip.width
            && table.y + table.height <= strip.y + strip.height,
        "{table:?} in {strip:?}"
    );
    ui.resize([1180, 780]);
    ui.render().unwrap();
    assert!(ui.semantics("pin-trial").unwrap().is_none());
    assert!(ui.click("unpin-trial").unwrap());
    assert!(ui.read(|d| d.tabs[0].work.compare.pinned().is_none()));
    ui.render().unwrap();
    assert!(ui.semantics("pin-trial").unwrap().is_some());
}
