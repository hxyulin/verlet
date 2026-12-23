use super::motor_config;
use crate::{
    Binding, BindingId, CallError, Capability, ClockSource, Descriptor, Error, Field, MockHandlers,
    MockTarget, Operation, Role, ScalarType, Signature, SourceError, Unit, Value,
};
use std::sync::{Arc, Mutex};

const TICKS: u64 = 1500;
const COMMAND: f32 = 10.0;

struct Controller {
    kp: f32,
    ki: f32,
    trial: u64,
    integral: f32,
    // Keep the current trial so a delayed sampler can observe earlier ticks.
    speed: Vec<f32>,
    /// The pair that computed this trial's first tick.
    initial: (f32, f32),
    /// First tick of this trial computed with another pair.
    changed_from: Option<usize>,
}

impl Controller {
    /// Returns the tick's index within the current trial.
    fn advance(&mut self, us: u64) -> Result<usize, crate::SourceError> {
        let tick = us / 1000;
        let trial = tick / TICKS;
        if trial < self.trial {
            return Err(crate::SourceError::Gap("trial ended".into()));
        }
        if trial != self.trial {
            self.trial = trial;
            self.integral = 0.0;
            self.speed.truncate(1);
            self.initial = (self.kp, self.ki);
            self.changed_from = None;
        }
        let index = (tick % TICKS) as usize;
        while self.speed.len() <= index {
            let speed = *self
                .speed
                .last()
                .expect("each trial retains its initial speed");
            let error = COMMAND - speed;
            let u = self.kp * error + self.integral;
            if (u < 20.0 || error < 0.0) && (u > -20.0 || error > 0.0) {
                self.integral += self.ki * error * 0.001;
            }
            self.speed
                .push(speed + (u.clamp(-20.0, 20.0) - speed) * 0.005);
        }
        Ok(index)
    }

    /// One tick with the evidence that says which pair produced it.
    fn state(&mut self, us: u64) -> Result<Value, crate::SourceError> {
        let index = self.advance(us)?;
        Ok(Value::Record(
            [
                ("speed".into(), Value::F32(self.speed[index])),
                ("command".into(), Value::F32(COMMAND)),
                // Wraps like a firmware counter. Consecutive trials still differ by one.
                ("trial".into(), Value::U32(self.trial as u32)),
                ("trial_kp".into(), Value::F32(self.initial.0)),
                ("trial_ki".into(), Value::F32(self.initial.1)),
                (
                    "gains_changed".into(),
                    Value::Bool(self.changed_from.is_some_and(|first| index >= first)),
                ),
            ]
            .into(),
        ))
    }

    fn set(&mut self, us: u64, kp: f32, ki: f32) -> Result<(), crate::SourceError> {
        // Finish elapsed ticks using the old pair even if no watch was active.
        self.advance(us)?;
        if (kp.to_bits(), ki.to_bits()) != (self.kp.to_bits(), self.ki.to_bits()) {
            // A write on the final tick only affects the next trial.
            let first = self.speed.len();
            if first < TICKS as usize {
                self.changed_from.get_or_insert(first);
            }
        }
        self.kp = kp;
        self.ki = ki;
        Ok(())
    }

    fn config(&self) -> Value {
        Value::Record(
            [
                ("kp".into(), Value::F32(self.kp)),
                ("ki".into(), Value::F32(self.ki)),
            ]
            .into(),
        )
    }
}

/// A PI speed controller. Every 1,500 target ticks the plant starts from rest.
/// Sampling or adding a subscriber never advances the mock clock.
///
/// Each `motor.state` observation also carries the `trial` counter, the gains
/// that computed the trial's first tick and whether another pair has computed
/// any tick up to this one. All six fields share one target timestamp.
///
/// # Errors
/// Returns invalid declaration or binding errors.
pub fn tuning_target() -> Result<MockTarget, Error> {
    let mut target = MockTarget::new("pi-demo".parse()?);
    let controller = Arc::new(Mutex::new(Controller {
        kp: 0.5,
        ki: 10.0,
        trial: 0,
        integral: 0.0,
        speed: vec![0.0],
        initial: (0.5, 10.0),
        changed_from: None,
    }));
    let sample = controller.clone();
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let gain = Descriptor::scalar(ScalarType::F32);
    let state = Descriptor::record(
        "StepResponse",
        vec![
            Field::new("speed", speed.clone()),
            Field::new("command", speed),
            Field::new("trial", Descriptor::scalar(ScalarType::U32)),
            Field::new("trial_kp", gain.clone()),
            Field::new("trial_ki", gain),
            Field::new("gains_changed", Descriptor::scalar(ScalarType::Bool)),
        ],
    );
    let telemetry: BindingId = "telemetry".parse()?;
    target.add_capability(
        Capability::new(
            "motor.state".parse()?,
            vec![Role::Signal],
            vec![Signature::Read(state.clone()), Signature::Subscribe(state)],
        ),
        &[Operation::Read, Operation::Subscribe],
        MockHandlers::default()
            .sample(move |us| {
                sample
                    .lock()
                    .map_err(|_| SourceError::Failed("controller lock poisoned".into()))?
                    .state(us)
            })
            .subscriptions([Binding::stream(
                telemetry.clone(),
                1000,
                ClockSource::Target,
            )])
            .scheduled_stream(telemetry),
    )?;
    let read = controller.clone();
    target.add_capability(
        motor_config()?,
        &[Operation::Read, Operation::Write, Operation::Subscribe],
        MockHandlers::default()
            .sample(move |_| {
                Ok(read
                    .lock()
                    .map_err(|_| SourceError::Failed("controller lock poisoned".into()))?
                    .config())
            })
            .write_at(move |us, value| {
                let Value::Record(fields) = value else {
                    return Err(CallError::Rejected("expected a gain record".into()));
                };
                let (Some(Value::F32(kp)), Some(Value::F32(ki))) =
                    (fields.get("kp"), fields.get("ki"))
                else {
                    return Err(CallError::Rejected("expected f32 gains kp and ki".into()));
                };
                controller
                    .lock()
                    .map_err(|_| CallError::Failed("controller lock poisoned".into()))?
                    .set(us, *kp, *ki)
                    .map_err(|e| CallError::Rejected(e.to_string()))
            }),
    )?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CheckedWrite, Session};

    fn speed(session: &Session) -> f32 {
        let Value::Record(state) = session.read(&"motor.state".parse().unwrap()).unwrap().value
        else {
            panic!()
        };
        let Value::F32(speed) = state["speed"] else {
            panic!()
        };
        speed
    }

    #[test]
    fn trials_are_driven_by_time_and_edits_cannot_change_elapsed_ticks() {
        let a = tuning_target().unwrap();
        let b = tuning_target().unwrap();
        let (s, t) = (a.open().unwrap(), b.open().unwrap());
        let id = "motor.config".parse().unwrap();
        let base = s.read(&id).unwrap().value;
        let mut next = base.clone();
        let Value::Record(fields) = &mut next else {
            panic!()
        };
        fields.insert("kp".into(), Value::F32(1.8));
        for _ in 0..300 {
            a.advance_us(1000).unwrap();
            speed(&s);
        }
        b.advance_us(300_000).unwrap();
        assert!(
            matches!(t.write_checked(&id, &base, next.clone()), Ok(CheckedWrite::Applied {readback: Ok(v)}) if v == next)
        );
        assert_eq!(speed(&s), speed(&t));
        assert!(
            matches!(t.write_checked(&id,&base,base.clone()), Ok(CheckedWrite::Conflict(v)) if v==next)
        );
        a.advance_us(1_200_000).unwrap();
        b.advance_us(1_200_000).unwrap();
        for (target, session, expected_peak, expected_rms) in
            [(&a, &s, 11.5315, 2.5895), (&b, &t, 10.0463, 1.8945)]
        {
            let mut peak = 0.0f32;
            let mut error = 0.0;
            for _ in 0..TICKS {
                let y = speed(session);
                peak = peak.max(y);
                error += (COMMAND - y).powi(2);
                target.advance_us(1000).unwrap();
            }
            assert!((peak - expected_peak).abs() < 0.001);
            assert!(((error / TICKS as f32).sqrt() - expected_rms).abs() < 0.001);
        }
    }

    /// Speed, trial, initial pair and the changed flag at one target time.
    fn evidence(c: &mut Controller, us: u64) -> (f32, u32, (f32, f32), bool) {
        let Value::Record(state) = c.state(us).unwrap() else {
            panic!()
        };
        match (
            &state["speed"],
            &state["trial"],
            &state["trial_kp"],
            &state["trial_ki"],
            &state["gains_changed"],
        ) {
            (Value::F32(y), Value::U32(n), Value::F32(kp), Value::F32(ki), Value::Bool(b)) => {
                (*y, *n, (*kp, *ki), *b)
            }
            _ => panic!(),
        }
    }

    #[test]
    fn trial_evidence_belongs_to_the_sampled_tick() {
        let mut c = Controller {
            kp: 0.5,
            ki: 10.0,
            trial: 0,
            integral: 0.0,
            speed: vec![0.0],
            initial: (0.5, 10.0),
            changed_from: None,
        };
        let old = (0.5, 10.0);
        let new = (1.8, 10.0);
        let (settled, ..) = evidence(&mut c, 1_499_000);
        assert!(settled > 10.0);
        assert_eq!(evidence(&mut c, 1_500_000), (0.0, 1, old, false));

        // A sampler that runs behind the write still sees the old pair's ticks.
        let before = evidence(&mut c, 2_000_000);
        c.set(2_200_000, new.0, new.1).unwrap();
        assert_eq!(evidence(&mut c, 2_000_000), before);
        assert!(!evidence(&mut c, 2_200_000).3);
        assert_eq!(evidence(&mut c, 2_201_000).2, old);
        assert!(evidence(&mut c, 2_201_000).3);
        // Writing the first pair back cannot make the trial clean again.
        c.set(2_300_000, old.0, old.1).unwrap();
        assert!(evidence(&mut c, 2_400_000).3);
        assert!(!evidence(&mut c, 2_000_000).3);

        // An identical write changes nothing.
        assert_eq!(evidence(&mut c, 3_000_000), (0.0, 2, old, false));
        c.set(3_100_000, old.0, old.1).unwrap();
        assert!(!evidence(&mut c, 3_200_000).3);

        // The final tick was already computed. Only the next trial uses the new pair.
        c.set(4_499_000, new.0, new.1).unwrap();
        assert!(!evidence(&mut c, 4_499_000).3);
        assert_eq!(evidence(&mut c, 4_500_000), (0.0, 3, new, false));

        // A 100 Hz reader last sampled at tick 1490. A write at tick 1495
        // leaves that sample clean and gives the next trial its own pair.
        let last = evidence(&mut c, 5_990_000);
        c.set(5_995_000, old.0, old.1).unwrap();
        assert_eq!(evidence(&mut c, 5_990_000), last);
        assert_eq!((last.2, last.3), (new, false));
        assert!(evidence(&mut c, 5_996_000).3);
        assert_eq!(evidence(&mut c, 6_000_000), (0.0, 4, old, false));
        assert!(matches!(
            c.state(5_990_000),
            Err(crate::SourceError::Gap(_))
        ));
    }

    #[test]
    fn a_session_write_marks_the_rest_of_the_trial() {
        let mut target = tuning_target().unwrap();
        let session = target.open().unwrap();
        let state = |field: &str| {
            let Value::Record(state) = session.read(&"motor.state".parse().unwrap()).unwrap().value
            else {
                panic!()
            };
            state[field].clone()
        };
        target.advance_us(1_700_000).unwrap();
        assert_eq!(state("trial"), Value::U32(1));
        assert_eq!(state("gains_changed"), Value::Bool(false));
        let id = "motor.config".parse().unwrap();
        let base = session.read(&id).unwrap().value;
        let mut next = base.clone();
        let Value::Record(fields) = &mut next else {
            panic!()
        };
        fields.insert("kp".into(), Value::F32(1.8));
        let mut gains = session.watch(&id, 1000).unwrap();
        target.sample_due();
        assert!(
            matches!(gains.poll().unwrap(), Some(crate::WatchEvent::Sample(v)) if v.value == base)
        );
        session.write(&id, next.clone()).unwrap();
        assert_eq!(state("gains_changed"), Value::Bool(false));
        target.advance_us(1000).unwrap();
        target.sample_due();
        assert!(
            matches!(gains.poll().unwrap(), Some(crate::WatchEvent::Sample(v)) if v.value == next)
        );
        assert_eq!(state("gains_changed"), Value::Bool(true));
        assert_eq!(state("trial_kp"), Value::F32(0.5));
        target.advance_us(1_299_000).unwrap();
        assert_eq!(state("trial"), Value::U32(2));
        assert_eq!(state("trial_kp"), Value::F32(1.8));
        assert_eq!(state("gains_changed"), Value::Bool(false));
    }
}
