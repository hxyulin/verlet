//! The CLI and desktop example target and signal generators.

use crate::{
    Binding, BindingId, Capability, ClockSource, Descriptor, Error, Field, Limits, MockHandlers,
    MockSignal, MockTarget, Operation, Role, ScalarType, Signature, Unit, Value,
};

const TARGET_ID: &str = "sim-1";

mod tuning;
pub use tuning::tuning_target;

/// The first positive integer an f64 cannot represent exactly.
const COUNTER_START: u64 = 9_007_199_254_740_993;

/// Build the demo with scheduled motor telemetry, polled signals and read-only gains.
///
/// # Errors
/// Reports invalid declarations or conflicting registrations.
pub fn target() -> Result<MockTarget, Error> {
    let mut target = MockTarget::new(TARGET_ID.parse()?);
    target.add_signal(
        MockSignal::f32("sim.speed".parse()?, Unit::RadiansPerSecond, speed_at)
            .with_path("firmware.sim.speed"),
    )?;
    target.add_signal(
        MockSignal::u64("sim.counter".parse()?, Unit::Count, |us| {
            COUNTER_START + us / 1000
        })
        .with_path("firmware.sim.counter"),
    )?;
    let float = Descriptor::scalar(ScalarType::F32);
    let state = Descriptor::record(
        "MotorState",
        vec![
            Field::new("speed", float.clone().with_unit(Unit::RadiansPerSecond)),
            Field::new("current", float.clone().with_unit("A".parse()?)),
            Field::new("temperature", float.clone().with_unit("°C".parse()?)),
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
            .sample(|us| Ok(motor_state(us)))
            .subscriptions([
                Binding::poll("mock".parse()?, 100, ClockSource::Host),
                Binding::stream(telemetry.clone(), 1000, ClockSource::Target),
            ])
            .scheduled_stream(telemetry),
    )?;

    target.add_capability(
        motor_config()?,
        &[Operation::Read, Operation::Subscribe],
        MockHandlers::default().sample(|_| {
            Ok(Value::Record(
                [
                    ("kp".into(), Value::F32(2.0)),
                    ("ki".into(), Value::F32(0.2)),
                ]
                .into(),
            ))
        }),
    )?;

    target.add_capability(
        Capability::new(
            "motor.home".parse()?,
            vec![Role::Procedure],
            vec![Signature::Invoke {
                input: Descriptor::record(
                    "HomeRequest",
                    vec![Field::new("offset", float.with_unit("rad".parse()?))],
                ),
                output: Descriptor::invocation_id(),
            }],
        ),
        &[],
        MockHandlers::default(),
    )?;
    Ok(target)
}

fn motor_config() -> Result<Capability, Error> {
    let float = Descriptor::scalar(ScalarType::F32);
    let config = Descriptor::record(
        "MotorConfig",
        vec![
            Field::new("kp", float.clone().with_limits(Limits::F32(0.0, 100.0))),
            Field::new("ki", float.with_limits(Limits::F32(0.0, 10.0))),
        ],
    );
    Ok(Capability::new(
        "motor.config".parse()?,
        vec![Role::Parameter],
        vec![
            Signature::Read(config.clone()),
            Signature::Write(config.clone()),
            Signature::Subscribe(config),
        ],
    ))
}

fn motor_state(time_us: u64) -> Value {
    Value::Record(
        [
            ("speed".into(), Value::F32(speed_at(time_us))),
            ("current".into(), Value::F32(1.5)),
            ("temperature".into(), Value::F32(36.0)),
        ]
        .into(),
    )
}

/// A two-second triangle wave between 8 and 12 rad/s.
fn speed_at(time_us: u64) -> f32 {
    let phase = time_us % 2_000_000;
    let ramp = phase.min(2_000_000 - phase);
    8.0 + 4.0 * (ramp as f32 / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WatchEvent;

    #[test]
    fn all_signals_agree_at_the_same_time_across_rates() {
        let mut target = target().unwrap();
        let session = target.open().unwrap();
        for cap in session
            .capabilities()
            .filter(|c| c.signature(Operation::Subscribe).is_some())
        {
            let mut slow = session.watch(&cap.id, 2).unwrap();
            let mut fast = session.watch(&cap.id, 10).unwrap();
            for i in 0..=20 {
                target.sample_due();
                let Some(WatchEvent::Sample(a)) = fast.poll().unwrap() else {
                    panic!("missing fast sample")
                };
                if i % 5 == 0 {
                    let Some(WatchEvent::Sample(b)) = slow.poll().unwrap() else {
                        panic!("missing slow sample")
                    };
                    assert_eq!(a.time_us, b.time_us);
                    assert_eq!(a.value, b.value);
                    assert_eq!(a.value, session.read(&cap.id).unwrap().value);
                    if cap.id.as_str() == "sim.speed" {
                        assert_eq!(a.value, Value::F32([8.0, 10.0, 12.0, 10.0, 8.0][i / 5]));
                    } else if cap.id.as_str() == "sim.counter" {
                        assert_eq!(a.value, Value::U64(COUNTER_START + a.time_us / 1000));
                    }
                }
                target.advance_us(100_000).unwrap();
            }
        }
    }
}
