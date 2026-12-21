//! Every history here comes from watches on the tuning mock's manual clock.
use super::*;
use verlet_core::{GapReason, MockTarget, Selector, Session, Watch, demo::tuning_target};

const FIELDS: [&str; 6] = [
    "speed",
    "command",
    "trial",
    "trial_kp",
    "trial_ki",
    "gains_changed",
];

struct Rig {
    target: MockTarget,
    session: Session,
    watches: Vec<Watch>,
    fields: Vec<Vec<WatchEvent>>,
}

impl Rig {
    /// Starts every 100 Hz watch `lead_us` into the first trial.
    fn new(lead_us: u64) -> Self {
        let target = tuning_target().unwrap();
        target.advance_us(lead_us).unwrap();
        let session = target.open().unwrap();
        let watches = FIELDS
            .iter()
            .map(|field| {
                session
                    .watch_selected(
                        &"motor.state".parse().unwrap(),
                        &[Selector::Field((*field).into())],
                        100,
                    )
                    .unwrap()
            })
            .collect();
        Self {
            target,
            session,
            watches,
            fields: vec![Vec::new(); FIELDS.len()],
        }
    }

    fn drain(&mut self) {
        self.target.sample_due();
        for (watch, events) in self.watches.iter_mut().zip(&mut self.fields) {
            while let Some(event) = watch.poll().unwrap() {
                events.push(event);
            }
        }
    }

    /// Samples every 10 ms up to, but not at, `us` on the target clock.
    fn run_to(&mut self, us: u64) {
        loop {
            self.drain();
            let now = self.target.time_us().unwrap();
            if now + 10_000 > us {
                self.target.advance_us(us - now).unwrap();
                return;
            }
            self.target.advance_us(10_000).unwrap();
        }
    }

    fn set(&self, kp: f32, ki: f32) {
        self.session
            .write(
                &"motor.config".parse().unwrap(),
                Value::Record(
                    [("kp".into(), Value::F32(kp)), ("ki".into(), Value::F32(ki))].into(),
                ),
            )
            .unwrap();
    }

    fn trials(&self) -> Vec<Trial> {
        trials(&self.fields)
    }
}

fn trials(fields: &[Vec<WatchEvent>]) -> Vec<Trial> {
    extract(&Columns {
        response: &fields[0],
        command: &fields[1],
        marker: &fields[2],
        gains: &[&fields[3], &fields[4]],
        changed: &fields[5],
    })
}

fn states(trials: &[Trial]) -> Vec<State> {
    trials.iter().map(|t| t.state).collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) -> bool {
    (actual - expected).abs() <= tolerance
}

#[test]
fn clean_trials_carry_their_gains_and_match_the_model() {
    let mut rig = Rig::new(0);
    rig.run_to(3_200_000);
    rig.set(1.8, 10.);
    rig.run_to(6_200_000);
    let trials = rig.trials();
    assert_eq!(
        states(&trials),
        [
            State::Partial,
            State::Complete,
            State::Mixed,
            State::Complete,
            State::Running
        ]
    );
    let (before, after) = (&trials[1], &trials[3]);
    assert_eq!((before.marker, before.start_us), (1, 1_500_000));
    assert_eq!((after.marker, after.start_us), (3, 4_500_000));
    assert_eq!(before.gains, [0.5, 10.]);
    // The mixed trial still reports the pair it started with.
    assert_eq!(trials[2].gains, [0.5, 10.]);
    assert_eq!(after.gains, [f64::from(1.8f32), 10.]);
    for trial in [before, after] {
        assert_eq!(trial.uncertainty_us, Some(10_000));
        assert_eq!(trial.points.len(), 150);
        assert_eq!(trial.duration_us(), 1_490_000);
        assert_eq!(trial.command, 10.);
    }
    assert_eq!(before.shared_window(after), (1_490_000, true));

    let m = before.metrics(1_490_000);
    assert!(close(m.overshoot_percent.unwrap(), 15.31, 0.01));
    let peak = m.peak.unwrap();
    assert_eq!(peak.offset_us, 460_000);
    assert!(close(peak.value, 11.531, 0.001));
    assert!(close(m.rise_us.unwrap(), 219_100., 200.));
    assert_eq!(m.settling_us, Some(1_050_000));
    assert!(close(m.steady_error.unwrap(), -0.0212, 0.0005));
    assert!(close(m.rms_error, 2.6473, 0.0005));
    assert!(close(m.absolute_error, 1.9342, 0.0005));

    let m = after.metrics(1_490_000);
    assert!(close(m.overshoot_percent.unwrap(), 0.463, 0.005));
    assert_eq!(m.peak.unwrap().offset_us, 600_000);
    assert!(close(m.rise_us.unwrap(), 220_300., 200.));
    assert_eq!(m.settling_us, Some(360_000));
    assert!(close(m.steady_error.unwrap(), -0.0009, 0.0002));
    assert!(close(m.rms_error, 1.9746, 0.0005));
    assert!(close(m.absolute_error, 1.0309, 0.0005));

    // A shorter window measures only its own samples. Passing through the
    // band on the way up is not settling.
    let m = before.metrics(300_000);
    assert_eq!(m.peak.unwrap().offset_us, 300_000);
    assert!(close(m.overshoot_percent.unwrap(), 0.96, 0.01));
    assert_eq!((m.settling_us, m.steady_error), (None, None));
}

#[test]
fn a_flat_response_still_has_trials() {
    let mut rig = Rig::new(0);
    rig.set(0., 0.);
    rig.run_to(4_600_000);
    let trials = rig.trials();
    assert_eq!(
        states(&trials),
        [
            State::Mixed,
            State::Complete,
            State::Complete,
            State::Running
        ]
    );
    let flat = &trials[1];
    assert_eq!(flat.gains, [0., 0.]);
    assert!(flat.points.iter().all(|p| p.value == 0.));
    let m = flat.metrics(flat.duration_us());
    assert_eq!(m.rise_us, None);
    assert_eq!(m.settling_us, None);
    assert_eq!(m.steady_error, None);
    assert_eq!(m.overshoot_percent, Some(0.));
    assert_eq!(m.rms_error, 10.);
    assert!(close(m.absolute_error, 14.9, 1e-9));

    // Weak gains rise too slowly to reach 90% or settle.
    let mut rig = Rig::new(0);
    rig.set(0.1, 0.5);
    rig.run_to(3_100_000);
    let slow = &rig.trials()[1];
    let m = slow.metrics(slow.duration_us());
    assert_eq!(
        (m.rise_us, m.settling_us, m.steady_error),
        (None, None, None)
    );
    assert_eq!(m.overshoot_percent, Some(0.));
    assert_eq!(m.peak.unwrap().offset_us, 1_490_000);
    assert!(close(m.rms_error, 7.2141, 0.0005));
}

#[test]
fn a_write_after_the_last_sample_belongs_to_the_next_trial() {
    let mut rig = Rig::new(0);
    // The last sample of trial 1 is at 2.99 s. Write between it and the reset.
    rig.run_to(2_995_000);
    rig.set(1.8, 10.);
    rig.run_to(4_600_000);
    let trials = rig.trials();
    assert_eq!(
        states(&trials),
        [
            State::Partial,
            State::Complete,
            State::Complete,
            State::Running
        ]
    );
    assert_eq!(trials[1].gains, [0.5, 10.]);
    assert_eq!(trials[2].gains, [f64::from(1.8f32), 10.]);
    // Every sample of trial 1 was computed before the write.
    let mut reference = Rig::new(0);
    reference.run_to(3_000_000);
    assert_eq!(trials[1].points, reference.trials()[1].points);

    // A write just after a reset is visible in that trial's later samples.
    let mut rig = Rig::new(0);
    rig.run_to(1_502_000);
    rig.set(1.8, 10.);
    rig.run_to(3_100_000);
    let trials = rig.trials();
    assert_eq!(states(&trials)[..2], [State::Partial, State::Mixed]);
    assert_eq!(trials[1].gains, [0.5, 10.]);
}

#[test]
fn shifted_sampling_bounds_the_start() {
    let mut rig = Rig::new(7_000);
    rig.run_to(3_100_000);
    let trials = rig.trials();
    assert_eq!(states(&trials)[..2], [State::Partial, State::Complete]);
    let trial = &trials[1];
    assert_eq!(trial.start_us, 1_507_000);
    assert_eq!(trial.uncertainty_us, Some(10_000));
    assert_eq!(trial.points.len(), 150);
    // The first sample is already 7 ms into the step.
    assert!(close(trial.points[0].value, 0.1814, 0.0005));
    let m = trial.metrics(trial.duration_us());
    assert!(close(m.peak.unwrap().value, 11.531, 0.001));
    assert!(close(m.overshoot_percent.unwrap(), 15.31, 0.35));
    assert!(close(m.rise_us.unwrap(), 219_100., 10_000.));
}

#[test]
fn missing_or_reordered_observations_exclude_only_their_trials() {
    let mut rig = Rig::new(0);
    rig.run_to(7_600_000);
    let clean = rig.fields.clone();
    assert_eq!(
        states(&trials(&clean)),
        [
            State::Partial,
            State::Complete,
            State::Complete,
            State::Complete,
            State::Complete,
            State::Running
        ]
    );
    let at = |us: u64| (us / 10_000) as usize;
    let gap = |events: &mut Vec<WatchEvent>, us: u64| {
        let WatchEvent::Sample(sample) = events[at(us)].clone() else {
            panic!()
        };
        events[at(us)] = WatchEvent::Gap {
            sequence: sample.sequence,
            time_us: sample.time_us,
            count: 1,
            reason: GapReason::Source("lost".into()),
        };
    };

    // The source lost one observation inside trial 1.
    let mut fields = clean.clone();
    for events in &mut fields {
        gap(events, 2_000_000);
    }
    let found = trials(&fields);
    assert_eq!(
        states(&found)[..3],
        [State::Partial, State::Interrupted, State::Complete]
    );
    assert_eq!(found.len(), 6);
    assert_eq!(found[1].points.len(), 149);

    // One missing gain sample is enough.
    let mut fields = clean.clone();
    gap(&mut fields[3], 2_000_000);
    assert_eq!(states(&trials(&fields))[1], State::Interrupted);

    // A companion can have a discontinuity even with every timestamp present.
    let mut fields = clean.clone();
    let WatchEvent::Sample(gain) = &mut fields[3][at(2_000_000)] else {
        panic!()
    };
    gain.sequence += 1;
    assert_eq!(states(&trials(&fields))[1], State::Interrupted);
    let mut fields = clean.clone();
    let repeated = fields[4][at(2_000_000)].clone();
    fields[4].insert(at(2_000_000), repeated);
    assert_eq!(states(&trials(&fields))[1], State::Interrupted);

    // A counter reset is not a wrap unless the previous value was the type's maximum.
    let mut fields = clean.clone();
    for event in &mut fields[2][at(3_000_000)..] {
        let WatchEvent::Sample(sample) = event else {
            panic!()
        };
        let Value::U32(n) = &mut sample.value else {
            panic!()
        };
        *n -= 2;
    }
    assert_eq!(
        states(&trials(&fields))[1..4],
        [State::Interrupted, State::Partial, State::Complete]
    );
    assert_eq!(next_marker(&Value::U32(u32::MAX)), Some(0));

    // Losing the first sample of trial 2 hides both boundaries.
    let mut fields = clean.clone();
    for events in &mut fields {
        gap(events, 3_000_000);
    }
    let found = trials(&fields);
    assert_eq!(
        states(&found)[..4],
        [
            State::Partial,
            State::Interrupted,
            State::Partial,
            State::Complete
        ]
    );
    assert_eq!(found[2].uncertainty_us, None);

    // A dropped event skips a sequence number without a gap record.
    let mut fields = clean.clone();
    for events in &mut fields {
        events.remove(at(4_000_000));
    }
    assert_eq!(
        states(&trials(&fields))[1..4],
        [State::Complete, State::Interrupted, State::Complete]
    );

    // A repeated timestamp is not a later sample.
    let mut fields = clean.clone();
    for events in &mut fields {
        let WatchEvent::Sample(next) = events[at(5_000_000) + 1].clone() else {
            panic!()
        };
        let WatchEvent::Sample(sample) = &mut events[at(5_000_000)] else {
            panic!()
        };
        sample.time_us = next.time_us;
    }
    assert_eq!(states(&trials(&fields))[3], State::Interrupted);

    // An invalid response value is never bridged.
    let mut fields = clean.clone();
    let WatchEvent::Sample(sample) = &mut fields[0][at(6_500_000)] else {
        panic!()
    };
    sample.value = Value::F32(f32::NAN);
    assert_eq!(states(&trials(&fields))[4], State::Interrupted);

    // A command that moves mid-trial has no single target.
    let mut fields = clean.clone();
    let WatchEvent::Sample(sample) = &mut fields[1][at(6_500_000)] else {
        panic!()
    };
    sample.value = Value::F32(12.);
    assert_eq!(states(&trials(&fields))[4], State::Retargeted);
}

#[test]
fn only_retained_and_joined_history_counts() {
    let mut rig = Rig::new(0);
    rig.run_to(7_600_000);
    // Age out the first 1.6 s, as the 10 s live history would.
    let mut fields = rig.fields.clone();
    for events in &mut fields {
        events.drain(..160);
    }
    let found = trials(&fields);
    assert_eq!(states(&found)[..2], [State::Partial, State::Complete]);
    assert_eq!((found[0].marker, found[0].start_us), (1, 1_600_000));
    assert_eq!(found[1].start_us, 3_000_000);

    // One column that starts later or ends earlier limits the joined range.
    let mut fields = rig.fields.clone();
    fields[2].drain(..160);
    fields[5].truncate(600);
    let found = trials(&fields);
    assert_eq!(found[0].start_us, 1_600_000);
    assert_eq!(
        states(&found),
        [State::Partial, State::Complete, State::Running]
    );
    assert_eq!(found[2].duration_us(), 5_990_000 - 4_500_000);

    fields[4].clear();
    assert!(trials(&fields).is_empty());

    // A reference outlives the window it came from.
    let reference = rig.trials()[1].clone();
    drop(rig);
    assert_eq!(reference.metrics(1_490_000).settling_us, Some(1_050_000));
}
