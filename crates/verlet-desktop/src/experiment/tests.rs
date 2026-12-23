//! Recordings here come from mocks on a manual clock, written by the
//! recorder. Hand-built columns cover what a mock cannot produce.
use super::*;
use crate::tests::{demo_desk, finish, frame};
use verlet_core::{
    GapReason, MockSignal, MockTarget, Sample, Session, SourceError, Value, WatchOptions,
    demo::tuning_target,
};
use verlet_recording::{Capture, Request};

fn close(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance
}

/// Records 100 Hz streams from a mock whose clock starts at zero, until the
/// clock passes `end_us`. The clock moves `chunk` samples at a time, once the
/// recorder has taken the last batch. `at` runs before each sample.
fn record(
    mut target: MockTarget,
    requests: Vec<Request>,
    path: &Path,
    end_us: u64,
    chunk: u64,
    mut at: impl FnMut(&Session, u64),
) {
    let session = target.open().unwrap();
    let streams = requests.len() as u64;
    let capture = Capture::subscribe(&session, requests).unwrap();
    let mut produced = 0;
    capture
        .write_with_progress(path, None, |stats| {
            if stats.samples + stats.missing < produced * streams {
                return false;
            }
            if target.time_us().unwrap() > end_us {
                return true;
            }
            for _ in 0..chunk {
                at(&session, target.time_us().unwrap());
                target.sample_due();
                target.advance_us(10_000).unwrap();
                produced += 1;
            }
            false
        })
        .unwrap();
}

const SHUFFLED: [&str; 6] = [
    "gains_changed",
    "trial_ki",
    "command",
    "speed",
    "trial",
    "trial_kp",
];

/// The PI demo through 6.2 s. The gains change to `kp` at 3.57 s, inside the
/// third trial. `fields` records one stream per field instead of the parent.
fn pi(path: &Path, fields: Option<&[&str]>, chunk: u64, kp: f32) {
    let state = |selection| Request {
        id: "motor.state".parse().unwrap(),
        selection,
        options: WatchOptions::new(100).binding("telemetry".parse().unwrap()),
        origin_json: None,
    };
    let requests = match fields {
        None => vec![state(vec![])],
        Some(fields) => fields
            .iter()
            .map(|field| state(vec![Selector::Field((*field).into())]))
            .collect(),
    };
    let mut written = false;
    record(
        tuning_target().unwrap(),
        requests,
        path,
        6_200_000,
        chunk,
        |session, now| {
            if now >= 3_570_000 && !written {
                written = true;
                let gains = [
                    ("kp".into(), Value::F32(kp)),
                    ("ki".into(), Value::F32(10.)),
                ];
                session
                    .write(
                        &"motor.config".parse().unwrap(),
                        Value::Record(gains.into()),
                    )
                    .unwrap();
            }
        },
    );
}

/// Adds a recording and scans it. The first one maps `response` by name.
fn load(e: &mut Experiment, path: &Path, response: &str) -> Arc<Source> {
    let source = Arc::new(Source::open(path).unwrap());
    let channel = source.channels.iter().position(|c| c.name == response);
    e.adopt(source.clone(), None, channel);
    e.scan_now();
    source
}

fn steps(e: &Experiment) -> Vec<(u64, Option<String>)> {
    let scan = e.scan().unwrap().as_ref().unwrap();
    scan.steps
        .iter()
        .map(|s| (s.time_us, s.excluded.clone()))
        .collect()
}

fn rows(e: &Experiment) -> [Option<Measured>; 2] {
    e.comparison().unwrap().rows
}

/// A PI recording with trial 1 as the baseline and trial 3 as the candidate.
fn tuned(path: &Path) -> Experiment {
    pi(path, None, 1, 1.8);
    let mut e = Experiment::default();
    load(&mut e, path, "motor.state.speed");
    e.choose(0, 1);
    e.choose(1, 3);
    e
}

#[test]
fn marked_trials_reproduce_the_documented_gain_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pi.mcap");
    let mut e = tuned(&path);
    assert!(e.marked && e.draft.trial);
    assert_eq!(e.method, Some(Method::Trial));
    assert_eq!(
        steps(&e),
        [
            (
                0,
                Some("The sample before the trial was not recorded".into())
            ),
            (1_500_000, None),
            (
                3_000_000,
                Some("The target changed gains during the trial".into())
            ),
            (4_500_000, None),
            (
                6_000_000,
                Some("No later trial starts in this recording".into())
            ),
        ]
    );
    let scan = e.scan().unwrap().as_ref().unwrap().clone();
    let markers: Vec<_> = scan.steps.iter().map(|s| s.marker).collect();
    assert_eq!(markers, [Some(0), Some(1), Some(2), Some(3), Some(4)]);
    assert_eq!(scan.steps[1].uncertainty_us, Some(10_000));

    let c = e.comparison().unwrap();
    assert!(c.mismatches.is_empty() && !c.truncated);
    assert_eq!(c.window_us, 1_490_000);
    let [before, after] = c.rows.map(Option::unwrap);
    assert!(close(before.value(Metric::Overshoot).unwrap(), 15.31, 0.01));
    assert!(close(after.value(Metric::Overshoot).unwrap(), 0.46, 0.01));
    assert_eq!(before.value(Metric::Settling), Ok(1_050_000.));
    assert_eq!(after.value(Metric::Settling), Ok(360_000.));
    assert!(close(before.value(Metric::Rise).unwrap(), 219_100., 200.));
    assert!(close(after.value(Metric::Rise).unwrap(), 220_300., 200.));
    assert!(close(c.change(Metric::Overshoot).unwrap(), -14.85, 0.02));
    assert_eq!(c.change(Metric::Settling), Some(-690_000.));
    assert_eq!(
        (before.samples, before.start, before.command),
        (150, 0., 10.)
    );

    let [baseline, candidate] = [0, 1].map(|slot| e.run(slot).unwrap());
    assert_eq!(
        baseline.gains,
        [("kp".to_owned(), 0.5), ("ki".to_owned(), 10.)]
    );
    assert_eq!(candidate.gains[0], ("kp".to_owned(), f64::from(1.8f32)));
    assert!(baseline.writes.is_empty() && candidate.writes.is_empty());
    assert_eq!(baseline.identity, [None, None]);
    // Both runs share one axis that starts at zero.
    let view = e.overlay.as_ref().unwrap();
    assert_eq!((view.pre_us, view.window.span), (0, 1_490_000));
    assert!(view.traces.iter().all(Option::is_some));
    assert_eq!(view.traces[1].as_ref().unwrap().events[0].time_us(), 0);

    // The trial that spans the write is shown but not measured, and it names the write.
    e.choose(1, 2);
    assert_eq!(
        e.run(1).unwrap().writes,
        ["motor.config written during the run, acknowledged"]
    );
    let c = e.comparison().unwrap();
    assert!(c.rows[0].is_some() && c.rows[1].is_none());
    assert_eq!(c.change(Metric::Overshoot), None);
    // Choosing the held step again releases it. The baseline stays.
    e.choose(1, 2);
    assert!(e.slots[1].is_none());
    assert_eq!(e.chosen(0), Some(1));
    assert_eq!(rows(&e)[0], Some(before));
}

#[test]
fn stream_order_batching_and_playback_state_do_not_change_a_measurement() {
    let dir = tempfile::tempdir().unwrap();
    let (parent, scalars) = (
        dir.path().join("parent.mcap"),
        dir.path().join("scalars.mcap"),
    );
    let mut e = tuned(&parent);
    let within = rows(&e);
    pi(&scalars, Some(&SHUFFLED), 5, 1.8);

    // The candidate now comes from a second recording of scalar streams.
    load(&mut e, &scalars, "");
    assert_eq!((e.files.len(), e.viewing), (2, 1));
    assert_eq!(e.chosen(1), None);
    e.choose(1, 3);
    let across = e.comparison().unwrap();
    assert_eq!(across.rows, within);
    assert!(across.mismatches.is_empty());
    e.choose(0, 1);
    assert_eq!(rows(&e), within);
    // The same bytes are one recording, however often they are opened.
    load(&mut e, &scalars, "");
    assert_eq!(e.files.len(), 2);

    // A replay tab that was sped up, zoomed and looped shares its index.
    let mut tab = Playback::open(&parent).unwrap();
    tab.speed = 8.;
    tab.span = 1_000;
    tab.looping = true;
    tab.begin = 2_000_000;
    let mut seen = Experiment::default();
    use sha2::{Digest, Sha256};
    let original = verlet_core::elf::hex(&Sha256::digest(std::fs::read(&parent).unwrap()));
    std::fs::write(&parent, b"replaced after replay opened").unwrap();
    let source = Arc::new(Source::new(&tab));
    assert_eq!(source.sha256, original);
    assert!(Arc::ptr_eq(&source.index, &tab.by_stream));
    let response = source
        .channels
        .iter()
        .position(|c| c.name == "motor.state.speed");
    seen.adopt(source, None, response);
    seen.scan_now();
    seen.choose(0, 1);
    seen.choose(1, 3);
    assert_eq!(rows(&seen), within);
}

#[test]
fn a_saved_experiment_reopens_to_the_same_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pi.mcap");
    let mut e = tuned(&path);
    assert!(e.dirty);
    e.slots[0].as_mut().unwrap().note = " kp 0.5 ".into();
    let manifest = dir.path().join("gain.verlet-experiment.toml");
    e.save(manifest.clone());
    assert!(!e.dirty, "{:?}", e.message);
    assert_eq!(e.name, "gain");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let sha256 = &e.files[0].source.sha256;
    for line in [
        "format = 1",
        "measurement = 1",
        "method = \"trial\"",
        "recording = \"pi.mcap\"",
        "note = \"kp 0.5\"",
        "clock = \"target\"",
        "sequence = 150",
        "time_us = 1500000",
        "time_us = 4500000",
        "id = \"motor.state\"",
        "role = \"marker\"",
        sha256.as_str(),
    ] {
        assert!(text.contains(line), "{line} in\n{text}");
    }
    assert_eq!(sha256.len(), 64);

    let reopened = Experiment::reopen(&manifest).unwrap();
    assert_eq!(rows(&reopened), rows(&e));
    assert_eq!([reopened.chosen(0), reopened.chosen(1)], [Some(1), Some(3)]);
    assert_eq!(reopened.slots[0].as_ref().unwrap().note, "kp 0.5");
    assert!(reopened.show && !reopened.dirty && reopened.draft.trial);

    // A manifest that changed on disk is not overwritten.
    std::fs::write(&manifest, text.replace("kp 0.5", "edited")).unwrap();
    e.dirty = true;
    e.save(manifest.clone());
    assert_eq!(
        e.message.as_deref(),
        Some("Experiment changed on disk. Reload it or save a copy.")
    );
    assert!(e.dirty);
    // Another path is a new file, and an existing one is never replaced unseen.
    let copy = dir.path().join("copy");
    e.save(copy.clone());
    assert!(!e.dirty, "{:?}", e.message);
    assert!(dir.path().join("copy.verlet-experiment.toml").exists());
    let other = dir.path().join("other.toml");
    std::fs::write(&other, "kept").unwrap();
    e.dirty = true;
    e.save(other.clone());
    assert!(e.dirty && e.message.is_some());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "kept");
}

#[test]
fn a_moved_or_changed_recording_keeps_the_other_run_until_it_is_located() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.mcap"), dir.path().join("b.mcap"));
    let mut e = tuned(&a);
    pi(&b, Some(&SHUFFLED), 1, 1.8);
    load(&mut e, &b, "");
    e.choose(1, 3);
    let expected = rows(&e);
    let manifest = dir.path().join("two.verlet-experiment.toml");
    e.save(manifest.clone());
    assert!(!e.dirty, "{:?}", e.message);

    std::fs::create_dir(dir.path().join("kept")).unwrap();
    let moved = dir.path().join("kept/b.mcap");
    std::fs::rename(&b, &moved).unwrap();
    let mut reopened = Experiment::reopen(&manifest).unwrap();
    let missing = |e: &Experiment, slot: usize| match &e.slots[slot].as_ref().unwrap().place {
        Place::Missing { reason, .. } => Some(reason.clone()),
        Place::File(_) => None,
    };
    assert_eq!(
        missing(&reopened, 1).as_deref(),
        Some("b.mcap is not beside the experiment")
    );
    assert_eq!(rows(&reopened), [expected[0], None]);
    // Saving keeps the run as it was written.
    reopened.save(manifest.clone());
    assert!(
        std::fs::read_to_string(&manifest)
            .unwrap()
            .contains("recording = \"b.mcap\"")
    );

    // Another file does not stand in for the saved bytes.
    reopened.adopt(Arc::new(Source::open(&a).unwrap()), Some(1), None);
    assert!(missing(&reopened, 1).is_some());
    assert!(
        reopened
            .message
            .as_deref()
            .unwrap()
            .contains("differs from the saved recording")
    );
    reopened.adopt(Arc::new(Source::open(&moved).unwrap()), Some(1), None);
    reopened.scan_now();
    assert_eq!(missing(&reopened, 1), None);
    assert_eq!(rows(&reopened), expected);
    reopened.save(manifest.clone());
    assert!(
        std::fs::read_to_string(&manifest)
            .unwrap()
            .contains("recording = \"kept/b.mcap\"")
    );

    // The same path with other bytes is not the saved recording.
    std::fs::remove_file(&a).unwrap();
    pi(&a, None, 1, 1.8);
    let changed = Experiment::reopen(&manifest).unwrap();
    assert_eq!(
        missing(&changed, 0).as_deref(),
        Some("a.mcap changed since the experiment was saved")
    );
    assert_eq!(rows(&changed), [None, expected[1]]);
}

#[test]
fn a_provided_set_is_evidence_that_the_comparison_does_not_need() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = tuned(&dir.path().join("pi.mcap"));
    let set = |name: &str, kp: &str| {
        let path = dir.path().join(name);
        let text = format!(
            "version = 1\nname = \"{name}\"\n\n[source]\ntarget = \"pi-demo\"\n\n[[parameters]]\nid = \"motor.kp\"\ntype = \"f32\"\nvalue = \"{kp}\"\n"
        );
        std::fs::write(&path, text).unwrap();
        path
    };
    let (before, after) = (set("before.toml", "0.5"), set("after.toml", "1.8"));
    e.provide(0, before);
    assert_eq!(e.set_changes(), None);
    e.provide(1, after.clone());
    assert_eq!(e.message, None);
    assert_eq!(e.set_changes().unwrap(), ["motor.kp  0.5 → 1.8"]);
    // A file that is no parameter set is refused.
    e.provide(1, dir.path().join("pi.mcap"));
    assert!(e.message.is_some());
    assert_eq!(
        e.slots[1].as_ref().unwrap().set.as_ref().unwrap().path,
        after
    );

    let manifest = dir.path().join("sets.verlet-experiment.toml");
    e.save(manifest.clone());
    assert!(!e.dirty, "{:?}", e.message);
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("path = \"after.toml\"") && text.contains("provenance = \"provided\""));

    let original = std::fs::read_to_string(&after).unwrap();
    std::fs::write(&after, original.replace("f32", "i32").replace("1.8", "2")).unwrap();
    let changed = Experiment::reopen(&manifest).unwrap();
    assert!(changed.set_changes().is_none());
    assert_eq!(rows(&changed), rows(&e));
    e.provide(1, after.clone());
    assert_eq!(
        e.set_changes().unwrap(),
        ["motor.kp type or fields changed"]
    );
    std::fs::remove_file(&after).unwrap();
    let reopened = Experiment::reopen(&manifest).unwrap();
    let held = reopened.slots[1].as_ref().unwrap().set.as_ref().unwrap();
    assert_eq!(
        held.document.as_ref().err().unwrap(),
        "not found beside the experiment"
    );
    assert!(
        reopened.slots[0]
            .as_ref()
            .unwrap()
            .set
            .as_ref()
            .unwrap()
            .document
            .is_ok()
    );
    assert_eq!(reopened.set_changes(), None);
    assert_eq!(rows(&reopened), rows(&e));
}

#[test]
fn other_versions_and_unknown_fields_are_never_measured_by_these_rules() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = tuned(&dir.path().join("pi.mcap"));
    let manifest = dir.path().join("v.verlet-experiment.toml");
    e.save(manifest.clone());
    let text = std::fs::read_to_string(&manifest).unwrap();

    let later = text.replace("measurement = 1", "measurement = 2");
    std::fs::write(&manifest, &later).unwrap();
    let mut reopened = Experiment::reopen(&manifest).unwrap();
    assert_eq!(reopened.unsupported, Some(2));
    assert!(reopened.files[0].scan.is_none());
    assert_eq!(rows(&reopened), [None, None]);
    // It cannot be saved over with results from other rules.
    reopened.save(manifest.clone());
    assert!(reopened.message.is_some());
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), later);

    for (edit, problem) in [
        (text.replace("format = 1", "format = 2"), "format"),
        (
            text.replace("measurement = 1", "measurement = 1\nscore = 3"),
            "score",
        ),
        (
            text.replace("method = \"trial\"", "method = \"guess\""),
            "method",
        ),
    ] {
        std::fs::write(&manifest, edit).unwrap();
        let error = Experiment::reopen(&manifest).err().unwrap();
        assert!(error.contains(problem), "{error}");
    }
}

fn setpoint(us: u64) -> f32 {
    match us {
        1_000_000..3_000_000 | 5_000_000..5_300_000 => 2.,
        _ => 0.,
    }
}

/// A first-order lag toward the setpoint with a 100 ms time constant.
fn speed(us: u64) -> f32 {
    let lag = |since: u64| (-(since as f64) / 100_000.).exp();
    let value = match us {
        0..1_000_000 => 0.,
        1_000_000..3_000_000 => 2. * (1. - lag(us - 1_000_000)),
        3_000_000..5_000_000 => 2. * lag(us - 3_000_000),
        5_000_000..5_300_000 => 2. * (1. - lag(us - 5_000_000)),
        _ => 2. * (1. - lag(300_000)) * lag(us - 5_300_000),
    };
    value as f32
}

/// A speed loop through 7.5 s: the setpoint steps up at 1 s, down at 3 s,
/// and pulses at 5 s. The speed misses one sample at 5.6 s.
fn speed_loop(path: &Path) {
    let mut target = MockTarget::new("loop".parse().unwrap());
    let unit = verlet_core::Unit::RadiansPerSecond;
    let id = |name: &str| -> verlet_core::CapabilityId { name.parse().unwrap() };
    let signals = [
        MockSignal::try_f32(id("loop.speed"), unit.clone(), |us| {
            if us == 5_600_000 {
                Err(SourceError::Gap("dropped".into()))
            } else {
                Ok(speed(us))
            }
        }),
        MockSignal::f32(id("loop.setpoint"), unit, setpoint),
        MockSignal::f32(id("loop.torque"), "A".parse().unwrap(), |_| 0.),
    ];
    let mut requests = Vec::new();
    for (signal, name) in signals
        .into_iter()
        .zip(["loop.speed", "loop.setpoint", "loop.torque"])
    {
        let signal = signal.with_path(name);
        requests.push(Request {
            id: id(name),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        });
        target.add_signal(signal).unwrap();
    }
    requests[0].origin_json =
        Some(r#"{"artifact":{"match":"verified","build_id":"0badc0de","boot_id":"42"}}"#.into());
    record(target, requests, path, 7_500_000, 1, |_, _| {});
}

#[test]
fn command_edges_measure_ordinary_steps_in_either_direction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.mcap");
    speed_loop(&path);
    let mut e = Experiment::default();
    let source = load(&mut e, &path, "loop.speed");
    let channel = |name: &str| source.channels.iter().position(|c| c.name == name).unwrap();
    // Nothing marks trials here, and no command sits beside the response.
    assert!(!e.marked && !e.draft.trial);
    assert_eq!(e.problem.as_deref(), Some("Choose the command signal."));
    assert!(e.scan().is_none());

    e.set_command(channel("loop.torque"));
    e.scan_now();
    // A constant command suggests no level.
    assert_eq!(
        e.problem.as_deref(),
        Some("Enter the command level that marks the step.")
    );
    e.draft.fields[0] = "1".into();
    e.scan_now();
    assert_eq!(
        e.scan().unwrap().as_ref().err().unwrap(),
        "The response is in rad/s and the command in A."
    );
    e.draft.fields[0].clear();
    e.set_command(channel("loop.setpoint"));
    e.scan_now();
    // A blank level starts at the middle of the command's range.
    assert_eq!(e.draft.fields[0], "1");
    assert_eq!(e.applied.as_ref(), Some(&e.draft));
    assert_eq!(
        steps(&e),
        [
            (1_000_000, None),
            (
                5_000_000,
                Some("loop.setpoint: changes again at 5300000 µs".into())
            ),
        ]
    );
    e.choose(0, 0);
    let c = e.comparison().unwrap();
    assert_eq!(c.window_us, 1_500_000);
    let up = c.rows[0].unwrap();
    assert_eq!((up.start, up.command, up.samples), (0., 2., 151));
    // tau ln 9 and tau ln 50 on a 10 ms grid.
    assert!(close(up.value(Metric::Rise).unwrap(), 219_722., 600.));
    assert_eq!(up.value(Metric::Settling), Ok(400_000.));
    assert_eq!(up.value(Metric::Overshoot), Ok(0.));
    let run = e.run(0).unwrap();
    assert_eq!(run.from, Some(0.));
    assert_eq!(run.window, [800_000, 2_500_000]);
    assert_eq!(run.step.uncertainty_us, Some(10_000));
    assert_eq!(run.identity, [Some("0badc0de".into()), Some("42".into())]);
    // The drawn window keeps the 200 ms before the edge.
    let view = e.overlay.as_ref().unwrap();
    assert_eq!((view.pre_us, view.window.span), (200_000, 1_700_000));
    assert!(view.traces[1].is_none());

    // The falling edges of the same recording, against the rising baseline.
    e.draft.slope = Slope::Falling;
    e.scan_now();
    // The rising anchor is no falling step.
    assert!(e.run(0).is_none());
    assert!(e.slots[0].as_ref().unwrap().run.as_ref().unwrap().is_err());
    assert_eq!(
        steps(&e),
        [
            (3_000_000, None),
            (
                5_300_000,
                Some("loop.speed: 1 missing at 5600000 µs".into())
            ),
        ]
    );
    e.choose(0, 0);
    let down = rows(&e)[0].unwrap();
    assert_eq!((down.command, e.run(0).unwrap().from), (0., Some(2.)));
    assert!(close(down.start, 2., 1e-6));
    assert!(close(down.value(Metric::Rise).unwrap(), 219_722., 600.));
    assert_eq!(down.value(Metric::Settling), Ok(400_000.));
    // An excluded step can be held. It shows its reason and no numbers.
    e.choose(1, 1);
    let c = e.comparison().unwrap();
    assert!(c.rows[1].is_none());
    assert_eq!(
        e.run(1).unwrap().measured.as_ref().err().unwrap(),
        "loop.speed: 1 missing at 5600000 µs"
    );

    // Settings survive the manifest, and a shorter window measures less.
    e.choose(1, 1);
    e.draft.fields = ["1".into(), "0.5".into(), "50".into(), "300".into()];
    e.scan_now();
    let short = rows(&e)[0].unwrap();
    assert_eq!(short.samples, 31);
    assert_eq!(short.value(Metric::Settling), Err("Not settled in window"));
    let manifest = dir.path().join("edge.verlet-experiment.toml");
    e.save(manifest.clone());
    assert!(!e.dirty, "{:?}", e.message);
    let text = std::fs::read_to_string(&manifest).unwrap();
    for line in [
        "method = \"edge\"",
        "slope = \"falling\"",
        "level = 1",
        "hysteresis = 0.5",
        "before_us = 50000",
        "after_us = 300000",
        "build_id = \"0badc0de\"",
        "boot_id = \"42\"",
    ] {
        assert!(text.contains(line), "{line} in\n{text}");
    }
    let reopened = Experiment::reopen(&manifest).unwrap();
    assert_eq!(reopened.method, e.method);
    assert_eq!(rows(&reopened), rows(&e));
}

/// A bench through 27 s whose `u8` trial counter advances every 100 ms, so
/// it wraps, and whose gain write at 1.25 s never confirms.
fn wrapping_bench(path: &Path) {
    use verlet_core::{
        Binding, CallError, Capability, Descriptor, Field, MockHandlers, Operation, Role, Signature,
    };
    let mut target = MockTarget::new("bench".parse().unwrap());
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let state = Descriptor::record(
        "State",
        vec![
            Field::new("speed", speed.clone()),
            Field::new("command", speed),
            Field::new("trial", Descriptor::scalar(ScalarType::U8)),
            Field::new("trial_kp", Descriptor::scalar(ScalarType::F32)),
            Field::new("gains_changed", Descriptor::scalar(ScalarType::Bool)),
        ],
    );
    let telemetry: BindingId = "telemetry".parse().unwrap();
    target
        .add_capability(
            Capability::new(
                "loop.state".parse().unwrap(),
                vec![Role::Signal],
                vec![Signature::Read(state.clone()), Signature::Subscribe(state)],
            ),
            &[Operation::Read, Operation::Subscribe],
            MockHandlers::default()
                .sample(|us| {
                    let since = (us % 100_000) as f32;
                    let fields = [
                        (
                            "speed".into(),
                            Value::F32(4. * (1. - (-since / 20_000.).exp())),
                        ),
                        ("command".into(), Value::F32(4.)),
                        ("trial".into(), Value::U8((us / 100_000) as u8)),
                        ("trial_kp".into(), Value::F32(1.)),
                        ("gains_changed".into(), Value::Bool(false)),
                    ];
                    Ok(Value::Record(fields.into()))
                })
                .subscriptions([Binding::stream(
                    telemetry.clone(),
                    1000,
                    ClockSource::Target,
                )])
                .scheduled_stream(telemetry.clone()),
        )
        .unwrap();
    let gain = Descriptor::scalar(ScalarType::F32);
    target
        .add_capability(
            Capability::new(
                "loop.gain".parse().unwrap(),
                vec![Role::Parameter],
                vec![Signature::Read(gain.clone()), Signature::Write(gain)],
            ),
            &[Operation::Read, Operation::Write],
            MockHandlers::default()
                .sample(|_| Ok(Value::F32(1.)))
                .write(|_| Err(CallError::Failed("no reply".into()))),
        )
        .unwrap();
    let request = Request {
        id: "loop.state".parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(100).binding(telemetry),
        origin_json: None,
    };
    let mut written = false;
    record(
        target,
        vec![request],
        path,
        27_000_000,
        1,
        |session, now| {
            if now >= 1_250_000 && !written {
                written = true;
                let reply = session.write(&"loop.gain".parse().unwrap(), Value::F32(2.));
                assert!(reply.is_err());
            }
        },
    );
}

#[test]
fn a_wrapped_trial_counter_and_a_lost_write_reply_do_not_mislead() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.mcap");
    wrapping_bench(&path);
    let mut e = Experiment::default();
    load(&mut e, &path, "loop.state.speed");
    assert!(e.draft.trial);
    let scan = e.scan().unwrap().as_ref().unwrap().clone();
    // Trial 3 happens at 0.3 s and again at 25.9 s, after the counter wraps.
    let again: Vec<_> = (0..scan.steps.len())
        .filter(|&i| scan.steps[i].marker == Some(3))
        .collect();
    assert_eq!(again, [3, 259]);
    assert_eq!(scan.steps[259].time_us, 25_900_000);
    assert_eq!(scan.steps[259].excluded, None);
    e.choose(0, 3);
    e.choose(1, 259);
    let manifest = dir.path().join("wrap.verlet-experiment.toml");
    e.save(manifest.clone());
    assert!(!e.dirty, "{:?}", e.message);
    let reopened = Experiment::reopen(&manifest).unwrap();
    assert_eq!(
        [reopened.chosen(0), reopened.chosen(1)],
        [Some(3), Some(259)]
    );
    assert_eq!(rows(&reopened), rows(&e));
    assert!(rows(&e).iter().all(Option::is_some));
    assert!(e.run(0).unwrap().writes.is_empty());

    // The write that got no reply is named on the run it falls in, and only there.
    e.choose(1, 12);
    let writes = &e.run(1).unwrap().writes;
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(
        writes[0].starts_with("loop.gain written during the run, outcome unknown"),
        "{writes:?}"
    );
    e.choose(1, 13);
    assert!(e.run(1).unwrap().writes.is_empty());
}

/// Samples with consecutive sequences.
fn column(points: &[(u64, f64)]) -> Vec<WatchEvent> {
    points
        .iter()
        .enumerate()
        .map(|(sequence, (time_us, value))| {
            WatchEvent::Sample(Sample {
                sequence: sequence as u64,
                time_us: *time_us,
                value: Value::F32(*value as f32),
            })
        })
        .collect()
}

/// A column sampled every 10 ms from `first_us`.
fn sampled(first_us: u64, values: &[f64]) -> Vec<WatchEvent> {
    let points: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (first_us + i as u64 * 10_000, *v))
        .collect();
    column(&points)
}

fn span(pre_us: u64, post_us: u64) -> Span {
    Span::new(pre_us, post_us).unwrap()
}

#[test]
fn an_edge_window_is_refused_at_the_first_observation_it_cannot_use() {
    let command = sampled(0, &[0., 0., 0., 4., 4., 4., 4., 4.]);
    let response = sampled(0, &[0., 0., 0., 0., 1., 3., 4., 4.]);
    let measure = |response: &[WatchEvent], command: &[WatchEvent], post_us| {
        edge_trial(
            ("speed", response),
            ("command", command),
            3,
            span(20_000, post_us),
        )
    };
    let (trial, from) = measure(&response, &command, 40_000).unwrap();
    assert_eq!((from, trial.command, trial.start_us), (0., 4., 30_000));
    assert_eq!(trial.uncertainty_us, Some(10_000));
    let offsets: Vec<_> = trial
        .points
        .iter()
        .map(|p| (p.offset_us, p.value))
        .collect();
    assert_eq!(
        offsets,
        [
            (0, 0.),
            (10_000, 1.),
            (20_000, 3.),
            (30_000, 4.),
            (40_000, 4.)
        ]
    );

    let refused = |response: &[WatchEvent], command: &[WatchEvent], post_us| {
        measure(response, command, post_us).err().unwrap()
    };
    // The recording ends before the window does.
    assert_eq!(
        refused(&response, &command, 50_000),
        "command: no observation at or after 80000 µs"
    );
    let mut moved = command.clone();
    moved[2] = column(&[(20_000, 1.)]).remove(0);
    if let WatchEvent::Sample(s) = &mut moved[2] {
        s.sequence = 2;
    }
    assert_eq!(
        refused(&response, &moved, 40_000),
        "command: not constant before the step at 10000 µs"
    );

    let mut gap = response.clone();
    gap[5] = WatchEvent::Gap {
        sequence: 5,
        time_us: 50_000,
        count: 2,
        reason: GapReason::BufferOverrun,
    };
    assert_eq!(
        refused(&gap, &command, 40_000),
        "speed: 2 missing at 50000 µs"
    );
    // A sequence that restarts is a reset, even with every timestamp in order.
    let mut reset = response.clone();
    for (i, event) in reset.iter_mut().enumerate().skip(5) {
        if let WatchEvent::Sample(s) = event {
            s.sequence = i as u64 - 5;
        }
    }
    assert_eq!(
        refused(&reset, &command, 40_000),
        "speed: sequence skips at 50000 µs"
    );
    let mut repeated = response.clone();
    if let WatchEvent::Sample(s) = &mut repeated[6] {
        s.time_us = 50_000;
    }
    assert_eq!(
        refused(&repeated, &command, 40_000),
        "speed: timestamp repeats or reverses at 50000 µs"
    );
    let mut infinite = response.clone();
    if let WatchEvent::Sample(s) = &mut infinite[4] {
        s.value = Value::F32(f32::NAN);
    }
    assert_eq!(
        refused(&infinite, &command, 40_000),
        "speed: no finite value at 40000 µs"
    );
    // One response sample after the edge is not a step response.
    assert_eq!(
        refused(&response[..4], &command, 10_000),
        "speed: no observation at or after 40000 µs"
    );
    let sparse = column(&[(0, 0.), (35_000, 1.), (80_000, 2.)]);
    assert_eq!(
        refused(&sparse, &command, 10_000),
        "speed: fewer than two samples from the step to the end"
    );
}

/// A run cut at the command edge at index `at`, as a scan would build it.
fn run(response: &[WatchEvent], command: &[WatchEvent], at: usize, rates: [u32; 2]) -> Run {
    let declared = |rate_hz| Declared {
        ty: ScalarType::F32,
        unit: Some(Unit::RadiansPerSecond),
        binding: "telemetry".parse().unwrap(),
        rate_hz,
    };
    let (trial, from) = edge_trial(
        ("speed", response),
        ("command", command),
        at,
        span(0, 100_000),
    )
    .unwrap();
    Run {
        step: Step {
            time_us: trial.start_us,
            sequence: at as u64,
            uncertainty_us: trial.uncertainty_us,
            marker: None,
            excluded: None,
        },
        window: [trial.start_us, trial.start_us + 100_000],
        measured: Ok(trial),
        from: Some(from),
        gains: Vec::new(),
        facts: Facts {
            clock: ClockSource::Target,
            response: declared(rates[0]),
            command: declared(rates[1]),
        },
        response: response.into(),
        command: command.into(),
        writes: Vec::new(),
        identity: [None, None],
    }
}

#[test]
fn runs_that_differ_in_setup_show_their_own_metrics_but_no_change() {
    let edge = Method::Edge(EdgeSettings {
        slope: Slope::Rising,
        level: Bound::Integer(1),
        hysteresis: Bound::Integer(0),
        span: span(0, 100_000),
    });
    let mut levels = vec![0.; 2];
    levels.extend([4.; 12]);
    let command = sampled(0, &levels);
    let rising = [0., 0., 0., 2., 3.6, 4.4, 4.1, 4., 4., 4., 4., 4., 4., 4.];
    let baseline = run(&sampled(0, &rising), &command, 2, [100, 100]);
    let same = compare([Some(&baseline), Some(&baseline)], &edge);
    assert!(same.mismatches.is_empty());
    assert_eq!(same.change(Metric::Overshoot), Some(0.));
    assert!(close(
        same.rows[0].unwrap().value(Metric::Overshoot).unwrap(),
        10.,
        1e-4
    ));

    // The same response sampled 3 ms after the edge starts late and is biased.
    let late = run(&sampled(3_000, &rising[..13]), &command, 2, [100, 100]);
    let delayed = compare([Some(&baseline), Some(&late)], &edge);
    let row = delayed.rows[1].unwrap();
    assert_eq!(late.measured.as_ref().unwrap().points[0].offset_us, 3_000);
    assert_eq!(row.start, 0.);
    assert!(delayed.mismatches.is_empty());

    let faster = run(&sampled(0, &rising), &command, 2, [200, 100]);
    let c = compare([Some(&baseline), Some(&faster)], &edge);
    assert_eq!(c.mismatches, ["Response rates differ (100 Hz, 200 Hz)"]);
    assert!(c.rows.iter().all(Option::is_some));
    assert_eq!(c.change(Metric::Rise), None);

    let mut other = faster.clone();
    other.facts = baseline.facts.clone();
    other.facts.clock = ClockSource::Host;
    other.facts.command.unit = None;
    other.facts.response.ty = ScalarType::I32;
    let c = compare([Some(&baseline), Some(&other)], &edge);
    assert_eq!(
        c.mismatches,
        [
            "Clocks differ (target, host)",
            "Response types differ (f32, i32)",
            "Command units differ (rad/s, none)",
        ]
    );

    let mut high = vec![0.; 2];
    high.extend([8.; 12]);
    let larger = run(&sampled(0, &rising), &sampled(0, &high), 2, [100, 100]);
    let c = compare([Some(&baseline), Some(&larger)], &edge);
    assert_eq!(c.mismatches, ["Command levels differ (0 to 4, 0 to 8)"]);

    // A step down from the same level is another direction.
    let mut drop = vec![8.; 2];
    drop.extend([4.; 12]);
    let falling = [8., 8., 8., 6., 4.4, 3.6, 3.9, 4., 4., 4., 4., 4., 4., 4.];
    let down = run(&sampled(0, &falling), &sampled(0, &drop), 2, [100, 100]);
    let c = compare([Some(&baseline), Some(&down)], &edge);
    assert_eq!(
        c.mismatches,
        [
            "Command levels differ (0 to 4, 8 to 4)",
            "Step directions differ (up, down)",
        ]
    );
    let measured = c.rows[1].unwrap();
    assert!(close(measured.value(Metric::Overshoot).unwrap(), 10., 1e-4));

    // A response that already sits at the command has no step to normalize.
    let flat = run(&sampled(0, &[4.; 14]), &command, 2, [100, 100]);
    let measured = flat.measure(100_000).unwrap();
    assert_eq!(
        measured.withheld,
        Some("The response starts at the command")
    );
    assert_eq!(
        measured.value(Metric::Rise),
        Err("The response starts at the command")
    );
    assert_eq!(measured.value(Metric::Rms), Ok(0.));
    // One that starts past the command would report a step in the wrong direction.
    let beyond = run(&sampled(0, &[5.; 14]), &command, 2, [100, 100]);
    assert_eq!(
        beyond.measure(100_000).unwrap().withheld,
        Some("The response starts beyond the command")
    );
    // A response that never gets there says which threshold it missed.
    let slow = [
        0., 0., 0., 0.1, 0.2, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3,
    ];
    let stuck = run(&sampled(0, &slow), &command, 2, [100, 100])
        .measure(100_000)
        .unwrap();
    assert_eq!(
        stuck.value(Metric::Rise),
        Err("Never reached 10% of the step")
    );
    assert_eq!(stuck.value(Metric::Settling), Err("Not settled in window"));
    let partial = [0., 0., 0., 1., 2., 3., 3., 3., 3., 3., 3., 3., 3., 3.];
    let short = run(&sampled(0, &partial), &command, 2, [100, 100])
        .measure(100_000)
        .unwrap();
    assert_eq!(
        short.value(Metric::Rise),
        Err("Never reached 90% of the step")
    );
}

#[test]
fn a_response_at_its_own_rate_is_measured_from_its_own_samples() {
    let mut levels = vec![0.; 2];
    levels.extend([4.; 12]);
    // The command steps at 20 ms on a 100 Hz grid. The response is at 200 Hz.
    let command = sampled(0, &levels);
    let mut values = vec![0., 0., 0., 0., 0., 1., 2., 3., 4.4, 4.4, 4.05, 3.8];
    values.resize(26, 4.);
    let points: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i as u64 * 5_000, *v))
        .collect();
    let run = run(&column(&points), &command, 2, [200, 100]);
    let m = run.measure(100_000).unwrap();
    assert_eq!(m.samples, 21);
    assert!(close(m.value(Metric::Overshoot).unwrap(), 10., 1e-4));
    // Of two equal extremes the first is the peak.
    assert_eq!(m.metrics.peak.unwrap().offset_us, 20_000);
    // Crossings are interpolated between the 5 ms samples around them.
    assert!(close(m.value(Metric::Rise).unwrap(), 15_142.857, 1.));
    // The response enters the band at 30 ms, leaves it at 35 ms and stays from 40 ms.
    assert_eq!(m.value(Metric::Settling), Ok(40_000.));
    // A shorter window ends before the response is back in the band for good.
    let cut = run.measure(35_000).unwrap();
    assert_eq!(cut.samples, 8);
    assert_eq!(cut.value(Metric::Settling), Err("Not settled in window"));
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_compare_two_trials_of_a_replayed_recording() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pi.mcap");
    pi(&path, None, 1, 1.8);
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let size = [1100, 760];
    let mut ui = TestUi::new(&graphics, size, demo_desk()).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |desk, cx| desk.load_recording(path.clone(), cx)));
    finish(&mut ui);
    assert!(ui.read(|d| d.media.selected == Some(0)));

    // The open menu opens the comparison on the replayed recording.
    assert!(ui.click("open-menu").unwrap());
    assert!(ui.click("compare-runs").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.read(|d| {
        let e = &d.experiment;
        e.show && e.files.len() == 1 && e.draft.trial && matches!(e.scan(), Some(Ok(_)))
    }));
    // A marked trial needs no command or edge settings.
    assert!(ui.element("adjust-steps").unwrap().is_some());
    assert!(ui.element("method-trial").unwrap().is_none());
    assert!(ui.element("experiment-strip").unwrap().is_none());
    assert!(ui.element("experiment-command").unwrap().is_none());
    assert!(ui.element("apply-step-settings").unwrap().is_none());
    assert!(ui.element("save-experiment").unwrap().is_none());
    frame(&mut ui, "experiment-steps", size);

    assert!(ui.click("baseline-1").unwrap());
    assert!(ui.click("candidate-3").unwrap());
    let c = ui.read(|d| d.experiment.comparison().unwrap());
    assert!(close(c.change(Metric::Overshoot).unwrap(), -14.85, 0.02));
    assert!(ui.element("overlay-plot").unwrap().is_some());
    let modal = ui.element("experiment").unwrap().unwrap().bounds;
    assert!(modal.height <= size[1] as f32, "{modal:?}");
    frame(&mut ui, "experiment-compared", size);

    assert!(ui.click("experiment-details").unwrap());
    assert!(ui.element("note-0").unwrap().is_some());
    assert!(ui.element("set-1").unwrap().is_some());
    let modal = ui.element("experiment").unwrap().unwrap().bounds;
    assert!(modal.height <= size[1] as f32, "{modal:?}");
    frame(&mut ui, "experiment-details", size);

    // An ordinary command step asks for its settings.
    assert!(ui.click("adjust-steps").unwrap());
    assert!(ui.click("method-edge").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.element("experiment-command").unwrap().is_some());
    assert!(ui.element("apply-step-settings").unwrap().is_some());
    assert!(ui.read(|d| !d.experiment.draft.trial));
    frame(&mut ui, "experiment-edge", size);

    assert!(ui.click("close-experiment").unwrap());
    assert!(ui.read(|d| !d.experiment.show && d.experiment.slots[0].is_some()));
    assert!(ui.element("experiment").unwrap().is_none());
}
