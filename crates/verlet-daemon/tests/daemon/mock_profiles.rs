//! Profiles sent as text to an owner in another process.

use super::*;
use verlet_core::{Device, mock_profile};

const PROFILE: &str = r#"
[target]
id = "chassis"
chip = "STM32H723VG"

[[signals]]
id = "motor.speed"
type = "f32"
source = { noise = { seed = 3, min = -1, max = 1 } }
subscriptions = [{ id = "telemetry", acquisition = "stream" }]

[[signals]]
id = "rx.overruns"
type = "u32"
source = { counter = { period_ms = 1 } }

[[parameters]]
id = "motor.serial"
type = "u64"
default = 9007199254740993
max = 18446744073709551615

[peripherals.USART1]
rx_overrun = "rx.overruns"
"#;

#[test]
fn clients_share_one_profile_session_with_its_peripherals() {
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = owner
        .attach(Attach::MockProfile(PROFILE.into()), Access::User, false)
        .unwrap();
    assert_eq!(attached.target.id.as_str(), "chassis");
    assert_eq!(attached.target.connection.device, Device::Mock);

    let a = owner.open(attached.id).unwrap();
    let b = host.client().open(attached.id).unwrap();
    let local = mock_profile::target(PROFILE).unwrap().open().unwrap();
    assert_eq!(b.chip(), Some("STM32H723VG"));
    assert_eq!(b.stm32(), local.stm32());
    assert!(b.stm32().unwrap().instance("USART1").is_some());
    // The chip allows nothing that a probe session would.
    assert_eq!(code(b.probe_diagnostics()), "invalid_request");

    // Two processes at different rates see the values of the profile.
    let speed = id("motor.speed");
    let mut watches = [(&a, 1000), (&b, 1000), (&b, 100)].map(|(session, rate)| {
        session
            .watch_with(&speed, &[], WatchOptions::new(rate))
            .unwrap()
    });
    assert_eq!(watches[0].binding().id.as_str(), "telemetry");
    for watch in &mut watches {
        for _ in 0..5 {
            let Receive::Event(WatchEvent::Sample(sample)) = watch.recv_timeout(WAIT).unwrap()
            else {
                panic!("expected a sample")
            };
            let replay = mock_profile::target(PROFILE).unwrap();
            replay.advance_us(sample.time_us).unwrap();
            let expected = replay.open().unwrap().read(&speed).unwrap().value;
            assert_eq!(sample.value, expected);
        }
    }

    let serial = id("motor.serial");
    let base = Value::U64(9_007_199_254_740_993);
    assert_eq!(a.read(&serial).unwrap().reading().value, base);
    a.write_checked(&serial, &base, Value::U64(u64::MAX))
        .unwrap();
    assert_eq!(
        b.read(&serial).unwrap().reading().value,
        Value::U64(u64::MAX)
    );
}

#[test]
fn the_owner_checks_a_profile_and_opens_no_path() {
    let host = Host::new(Limits::default());
    let client = host.client();
    let refuse = |text: String, message: &str| {
        let error = client
            .attach(Attach::MockProfile(text), Access::User, true)
            .unwrap_err();
        assert!(error.message().contains(message), "{error}");
        error.code().to_owned()
    };
    let twice = "[[signals]]\nid = \"a\"\ntype = \"u8\"\nsource = { constant = 1 }\n".repeat(2);
    let duplicate = format!("[target]\nid = \"b\"\n{twice}");
    assert_eq!(
        refuse(duplicate, "duplicate capability a"),
        "invalid_profile"
    );
    let bytes = "#".repeat(mock_profile::MAX_BYTES + 1);
    assert_eq!(refuse(bytes, "more than 262144 bytes"), "invalid_profile");
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    assert_eq!(refuse(path.into(), "line 1"), "invalid_profile");
    assert!(client.sessions().unwrap().is_empty());
}
