use super::*;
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
}

impl Controller {
    fn advance(&mut self, us: u64) -> Result<f32, crate::SourceError> {
        let tick = us / 1000;
        let trial = tick / TICKS;
        if trial < self.trial {
            return Err(crate::SourceError::Gap("trial ended".into()));
        }
        if trial != self.trial {
            self.trial = trial;
            self.integral = 0.0;
            self.speed.truncate(1);
        }
        let index = (tick % TICKS) as usize;
        while self.speed.len() <= index {
            let speed = *self.speed.last().unwrap();
            let error = COMMAND - speed;
            let u = self.kp * error + self.integral;
            if (u < 20.0 || error < 0.0) && (u > -20.0 || error > 0.0) {
                self.integral += self.ki * error * 0.001;
            }
            self.speed
                .push(speed + (u.clamp(-20.0, 20.0) - speed) * 0.005);
        }
        Ok(self.speed[index])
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
    }));
    let sample = controller.clone();
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let state = Descriptor::record(
        "StepResponse",
        vec![
            Field::new("speed", speed.clone()),
            Field::new("command", speed),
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
                let speed = sample.lock().unwrap().advance(us)?;
                Ok(Value::Record(
                    [
                        ("speed".into(), Value::F32(speed)),
                        ("command".into(), Value::F32(COMMAND)),
                    ]
                    .into(),
                ))
            })
            .subscriptions([Binding::stream(
                telemetry.clone(),
                1000,
                ClockSource::Target,
            )])
            .scheduled_stream(telemetry),
    )?;
    let config = motor_config();
    let read = controller.clone();
    target.add_capability(
        Capability::new(
            "motor.config".parse()?,
            vec![Role::Parameter],
            vec![Signature::Read(config.clone()), Signature::Write(config)],
        ),
        &[Operation::Read, Operation::Write],
        MockHandlers::default()
            .sample(move |_| Ok(read.lock().unwrap().config()))
            .write_at(move |us, value| {
                let Value::Record(fields) = value else {
                    unreachable!()
                };
                let (Value::F32(kp), Value::F32(ki)) = (fields["kp"].clone(), fields["ki"].clone())
                else {
                    unreachable!()
                };
                let mut control = controller.lock().unwrap();
                // Finish elapsed ticks using the old pair even if no watch was active.
                control
                    .advance(us)
                    .map_err(|e| crate::CallError::Rejected(e.to_string()))?;
                control.kp = kp;
                control.ki = ki;
                Ok(())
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
}
