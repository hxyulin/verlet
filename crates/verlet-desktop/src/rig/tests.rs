use super::*;
use verlet_core::{GapReason, Value};

const CLOCK: ClockSource = ClockSource::Target;

fn sample(time_us: u64, value: Value) -> WatchEvent {
    WatchEvent::Sample(verlet_core::Sample {
        sequence: 0,
        time_us,
        value,
    })
}
fn input(event: WatchEvent) -> Input {
    Input {
        clock: CLOCK,
        rate_hz: 100,
        event: Some(event),
        ended: false,
    }
}
fn channel(unit: AngleUnit, reversed: bool, offset: &str) -> Channel {
    Channel {
        signal: Some(0),
        unit: Some(unit),
        reversed,
        offset: offset.into(),
    }
}

#[test]
fn calibration_applies_the_sign_before_the_offset() {
    let degrees = |c: &Channel, raw| c.joint_angle(raw).map(|a| a.to_degrees().round());
    let c = channel(AngleUnit::Degrees, true, " 90 ");
    assert_eq!(degrees(&c, 30.), Ok(60.));
    let c = channel(AngleUnit::Radians, false, "-35");
    assert_eq!(degrees(&c, PI), Ok(145.));
    assert_eq!(
        degrees(&channel(AngleUnit::Degrees, false, ""), 12.),
        Ok(12.)
    );
    for offset in ["-", "ninety", "inf", "NaN"] {
        let c = channel(AngleUnit::Degrees, false, offset);
        assert!(degrees(&c, 0.).is_err(), "{offset}");
    }
    let unset = Channel {
        unit: None,
        ..channel(AngleUnit::Degrees, false, "")
    };
    assert_eq!(degrees(&unset, 0.), Err("Choose rad or deg"));
}

#[test]
fn only_angles_and_undeclared_units_can_drive_a_joint() {
    let float = |unit: &str| Descriptor::scalar(ScalarType::F32).with_unit(unit.parse().unwrap());
    assert!(accepts(&float("rad")) && accepts(&float("deg")) && accepts(&float("°")));
    assert!(!accepts(&float("rad/s")) && !accepts(&float("A")));
    assert!(accepts(&Descriptor::scalar(ScalarType::I16)));
    assert!(!accepts(&Descriptor::scalar(ScalarType::Bool)));
}

#[test]
fn evidence_separates_held_angles_from_unknown_ones() {
    let c = channel(AngleUnit::Degrees, false, "");
    let read = |input: &Input, at| c.read(Some(input), CLOCK, Some(at));
    let event = input(sample(1_000, Value::F32(10.)));
    assert_eq!(read(&event, 101_000).evidence, Evidence::Fresh);
    let stale = read(&event, 101_001);
    assert_eq!(stale.evidence, Evidence::Stale { age_us: 100_001 });
    assert!(stale.angle.is_some());
    // A slow signal gets three of its own periods.
    let slow = Input {
        rate_hz: 2,
        ..input(sample(0, Value::F32(10.)))
    };
    assert_eq!(read(&slow, 1_500_000).evidence, Evidence::Fresh);
    let ended = Input {
        ended: true,
        ..input(sample(1_000, Value::F32(10.)))
    };
    assert_eq!(read(&ended, 1_000).evidence.trust(), Trust::Held);

    let gap = input(WatchEvent::Gap {
        sequence: 1,
        time_us: 2_000,
        count: 4,
        reason: GapReason::BufferOverrun,
    });
    let other = Input {
        clock: ClockSource::Host,
        ..input(sample(1_000, Value::F32(10.)))
    };
    for (bad, at) in [
        (&gap, 2_000),
        // An event from the future is never used, even if the caller sends one.
        (&event, 999),
        (&other, 1_000),
        (&input(sample(0, Value::F32(f32::NAN))), 0),
    ] {
        let reading = read(bad, at);
        assert_eq!(reading.angle, None, "{:?}", reading.evidence);
        assert_eq!(reading.evidence.trust(), Trust::Unknown);
    }
    assert_eq!(read(&other, 1_000).evidence, Evidence::OtherClock);
    assert_eq!(c.read(None, CLOCK, Some(0)).evidence, Evidence::NotWatched);
}

#[test]
fn an_unknown_joint_makes_every_link_beyond_it_unknown() {
    let c = channel(AngleUnit::Degrees, false, "");
    let read = |time| {
        c.read(
            Some(&input(sample(time, Value::F32(90.)))),
            CLOCK,
            Some(500_000),
        )
    };
    let (fresh, stale, future) = (read(500_000), read(0), read(500_001));
    let trust = |readings| chain(readings).map(|l| l.trust);
    use Trust::*;
    assert_eq!(trust([&fresh, &stale, &fresh]), [Known, Held, Held]);
    assert_eq!(trust([&stale, &future, &fresh]), [Held, Unknown, Unknown]);
    assert_eq!(chain([&future, &fresh, &fresh])[0].angle, 0.);
}

#[test]
fn a_model_refuses_a_second_clock_until_the_first_is_cleared() {
    let clock_of = |i| [Some(ClockSource::Target), Some(ClockSource::Host), None][i];
    let unit = "deg".parse().unwrap();
    let mut rig = Rig::default();
    rig.bind(0, Role::Measured, 0, Some(&unit), clock_of)
        .unwrap();
    rig.channel(0, Role::Measured).offset = "5".into();
    let before = rig.channels.clone();
    assert!(
        rig.bind(1, Role::Commanded, 1, Some(&unit), clock_of)
            .is_err()
    );
    assert_eq!(rig.channels, before);
    // Replacing the only signal can change the clock. Its calibration goes too.
    rig.bind(0, Role::Measured, 1, None, clock_of).unwrap();
    assert_eq!(rig.clock(clock_of), Some(ClockSource::Host));
    assert_eq!(rig.channels[0][0].offset, "");
    assert_eq!(rig.channels[0][0].unit, None);
}
