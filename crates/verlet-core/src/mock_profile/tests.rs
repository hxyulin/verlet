use super::*;
use crate::{CheckedWrite, Device, Error, Selector, Watch, WatchEvent, WatchOptions};

fn id(text: &str) -> CapabilityId {
    text.parse().unwrap()
}

fn load(body: &str) -> Result<MockTarget, String> {
    target(&format!("[target]\nid = \"bench\"\n{body}")).map_err(|e| e.to_string())
}

fn events(watch: &mut Watch) -> Vec<(u64, Result<Value, &'static str>)> {
    std::iter::from_fn(|| watch.poll().unwrap())
        .map(|event| match event {
            WatchEvent::Sample(s) => (s.time_us, Ok(s.value)),
            WatchEvent::Gap {
                time_us, reason, ..
            } => (time_us, Err(reason.code())),
        })
        .collect()
}

const PROPOSED: &str = r#"
[target]
id = "chassis"
chip = "STM32H723VG"

[[signals]]
id = "motor.speed"
type = "f32"
unit = "rad/s"
source = { sine = { frequency = 2.0, amplitude = 100.0 } }

[[signals]]
id = "telemetry.rx.overruns"
type = "u32"
source = { counter = { period_ms = 5000 } }

[[parameters]]
id = "motor.kp"
type = "f32"
default = 1.5
min = 0.0
max = 20.0

[peripherals.USART1]
rx_overrun = "telemetry.rx.overruns"
"#;

#[test]
fn a_profile_is_an_ordinary_mock_with_a_chip() {
    let target = target(PROPOSED).unwrap();
    let session = target.open().unwrap();
    // The transport stays virtual. The chip grants nothing.
    assert_eq!(session.target().connection.device, Device::Mock);
    assert_eq!(session.chip(), Some("STM32H723VG"));
    let stm32 = session.stm32().unwrap();
    assert!(stm32.problems().is_empty());
    let metric = &stm32.instance("USART1").unwrap().metrics[0];
    assert_eq!(metric.signal, id("telemetry.rx.overruns"));

    let operations = |name| {
        session
            .bindings(&id(name))
            .iter()
            .map(|b| b.operation)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        operations("motor.speed"),
        [Operation::Read, Operation::Subscribe]
    );
    assert_eq!(operations("motor.kp"), [Operation::Read, Operation::Write]);

    target.advance_us(125_000).unwrap();
    let speed = session.read(&id("motor.speed")).unwrap();
    assert_eq!(speed.descriptor.unit, Some(crate::Unit::RadiansPerSecond));
    assert_eq!(speed.value, Value::F32(100.));
    target.advance_us(10_000_000).unwrap();
    assert_eq!(
        session.read(&id("telemetry.rx.overruns")).unwrap().value,
        Value::U32(2)
    );

    // A mock without a chip still differs from one without declarations.
    let plain = load("").unwrap().open().unwrap();
    assert!(plain.chip().is_none() && plain.stm32().is_none());
    let other = super::target("[target]\nid = \"a\"\nchip = \"RP2350\"").unwrap();
    let other = other.open().unwrap();
    assert_eq!(other.chip(), Some("RP2350"));
    assert!(other.stm32().unwrap().is_empty());
}

#[test]
fn parameters_hold_exact_typed_writes_within_bounds() {
    let target = load(
        r#"
        [[parameters]]
        id = "motor.kp"
        type = "f32"
        default = 1.5
        min = 0
        max = 20
        [[parameters]]
        id = "serial"
        type = "u64"
        default = 18446744073709551614
        min = 9007199254740993
        [[parameters]]
        id = "gains"
        record = "Gains"
        operations = ["read", "write", "subscribe"]
        fields = [
            { name = "axis", type = "i8", length = 3, default = [-1, 0, 1] },
            { name = "limit", type = "f32", default = 5, max = 10 },
        ]
        "#,
    )
    .unwrap();
    let session = target.open().unwrap();
    let kp = id("motor.kp");
    assert_eq!(session.read(&kp).unwrap().value, Value::F32(1.5));
    session.write(&kp, Value::F32(20.)).unwrap();
    assert_eq!(session.read(&kp).unwrap().value, Value::F32(20.));
    for bad in [Value::F32(20.5), Value::F32(-0.1), Value::U32(3)] {
        assert_eq!(
            session.write(&kp, bad),
            Err(Error::TypeMismatch(kp.clone()))
        );
    }
    assert!(matches!(
        session.write_checked(&kp, &Value::F32(1.5), Value::F32(2.)),
        Ok(CheckedWrite::Conflict(Value::F32(20.)))
    ));

    let serial = id("serial");
    assert_eq!(
        session.read(&serial).unwrap().value,
        Value::U64(u64::MAX - 1)
    );
    assert!(
        session
            .write(&serial, Value::U64(9_007_199_254_740_992))
            .is_err()
    );
    session.write(&serial, Value::U64(u64::MAX)).unwrap();
    assert_eq!(session.read(&serial).unwrap().value, Value::U64(u64::MAX));

    // A watch opened by another session sees the write.
    let gains = id("gains");
    let mut target = target;
    let mut watch = target.open().unwrap().watch(&gains, 10).unwrap();
    let Value::Record(mut next) = session.read(&gains).unwrap().value else {
        panic!()
    };
    assert_eq!(
        next["axis"],
        Value::Array(vec![Value::I8(-1), Value::I8(0), Value::I8(1)])
    );
    next.insert("limit".into(), Value::F32(11.));
    assert!(session.write(&gains, Value::Record(next.clone())).is_err());
    next.insert("limit".into(), Value::F32(-7.));
    session.write(&gains, Value::Record(next.clone())).unwrap();
    target.sample_due();
    assert_eq!(events(&mut watch), [(0, Ok(Value::Record(next)))]);
}

const STREAMS: &str = r#"
[[signals]]
id = "imu"
path = "board.imu"
roles = ["signal", "lab.imu"]
record = "Imu"
subscriptions = [
    { id = "slow", acquisition = "poll", max_rate_hz = 100, clock = "host" },
    { id = "telemetry", acquisition = "stream" },
]
fields = [
    { name = "accel", type = "f32", unit = "g", length = 3, sources = [
        { noise = { seed = 5, min = -1, max = 1 } },
        { noise = { seed = 5, min = -1, max = 1 } },
        { constant = 1 },
    ] },
    { name = "chip", record = "Chip", length = 2, fields = [
        { name = "ready", type = "bool", source = { counter = { period_ms = 20 } } },
        { name = "raw", type = "u16", source = { noise = { seed = 1, min = 0, max = 65535 } } },
    ] },
]
"#;

#[test]
fn values_ignore_how_many_watches_run_and_how_fast() {
    let run = |rates: &[u32]| {
        let mut target = load(STREAMS).unwrap();
        let session = target.open().unwrap();
        let mut watches: Vec<_> = rates
            .iter()
            .map(|&rate| session.watch(&id("imu"), rate).unwrap())
            .collect();
        let mut seen = vec![Vec::new(); rates.len()];
        for _ in 0..=100 {
            target.sample_due();
            for (seen, watch) in seen.iter_mut().zip(&mut watches) {
                seen.extend(events(watch));
            }
            target.advance_us(1_000).unwrap();
        }
        seen
    };
    let alone = run(&[100]).remove(0);
    assert_eq!(alone.len(), 11);
    let crowd = run(&[1000, 100, 50, 1000]);
    assert_eq!(crowd[1], alone);
    assert_eq!(crowd[0], crowd[3]);
    assert_eq!(crowd[0].len(), 101);
    for sample in alone.iter().chain(&crowd[2]) {
        assert!(crowd[0].contains(sample));
    }
    // Elements that share a seed still draw their own noise.
    let Ok(Value::Record(imu)) = &alone[0].1 else {
        panic!()
    };
    let Value::Array(accel) = &imu["accel"] else {
        panic!()
    };
    assert_ne!(accel[0], accel[1]);
    assert_eq!(accel[2], Value::F32(1.));
    let Value::Array(chips) = &imu["chip"] else {
        panic!()
    };
    assert_ne!(chips[0], chips[1]);
}

#[test]
fn routes_and_exposure_follow_the_profile() {
    let target = load(STREAMS).unwrap();
    let session = target.open().unwrap();
    let imu = id("imu");
    let capability = session.capabilities().next().unwrap();
    assert_eq!(capability.path, "board.imu");
    assert_eq!(capability.roles.len(), 2);
    // The poll comes first and serves up to its rate.
    assert_eq!(
        session.watch(&imu, 100).unwrap().binding().id.as_str(),
        "slow"
    );
    let fast = session.watch(&imu, 101).unwrap();
    assert_eq!(fast.binding().id.as_str(), "telemetry");
    // The profile feeds the stream itself.
    assert!(target.stream(&fast).is_err());
    let host = WatchOptions::new(500).clock(ClockSource::Host);
    assert_eq!(
        session.watch_with(&imu, &[], host).unwrap_err(),
        Error::InvalidRate(500)
    );
    let element = [Selector::Field("accel".into()), Selector::Index(2)];
    let reading = session.read_selected(&imu, &element).unwrap();
    assert_eq!(reading.value, Value::F32(1.));

    let target = load(
        r#"
        [[parameters]]
        id = "limit"
        type = "f32"
        default = 1
        expose = ["read"]
        [[parameters]]
        id = "secret"
        type = "u8"
        default = 1
        expose = []
        "#,
    )
    .unwrap();
    let session = target.open().unwrap();
    assert_eq!(session.capabilities().count(), 1);
    assert_eq!(
        session
            .write(&id("limit"), Value::F32(2.))
            .unwrap_err()
            .code(),
        "unsupported_operation"
    );
    // The full declaration stays available offline.
    let limit = target.catalog().get(&id("limit")).unwrap();
    assert!(limit.signature(Operation::Write).is_some());
    assert!(target.catalog().get(&id("secret")).is_some());
}

#[test]
fn faults_happen_at_fixed_target_times() {
    let mut target = load(
        r#"
        [[signals]]
        id = "adc"
        type = "u8"
        source = { constant = 7 }
        faults = [
            { gap = "frame lost", at_ms = 20, for_ms = 10, every_ms = 30 },
            { fail = "sensor offline", at_ms = 70 },
        ]
        "#,
    )
    .unwrap();
    let session = target.open().unwrap();
    let mut watch = session.watch(&id("adc"), 100).unwrap();
    let mut seen = Vec::new();
    let failure = loop {
        target.sample_due();
        match watch.poll() {
            Ok(Some(event)) => seen.push(matches!(event, WatchEvent::Sample(_))),
            Ok(None) => target.advance_us(10_000).unwrap(),
            Err(error) => break error,
        }
    };
    assert_eq!(seen, [true, true, false, true, true, false, true]);
    assert_eq!(target.time_us(), Ok(70_000));
    assert_eq!(failure.code(), "source_failed");
    assert!(failure.to_string().contains("sensor offline"));
}

#[test]
fn mistakes_name_the_entry_and_the_reason() {
    let signal = |rest: &str| format!("[[signals]]\nid = \"a.b\"\n{rest}\n");
    let counted = signal("type = \"u32\"\nsource = { counter = { period_ms = 1 } }");
    let parameter = |rest: &str| format!("[[parameters]]\nid = \"a.b\"\n{rest}\n");
    for (body, message) in [
        (
            "[[signals]]\ntype = \"u8\"".into(),
            "signals[0] needs an id",
        ),
        (
            "[[signals]]\nid = \"a b\"\ntype = \"u8\"\nsource = { constant = 1 }".into(),
            "a b: invalid capability ID",
        ),
        (signal(""), "a.b: needs either `type` or `record`"),
        (
            signal("type = \"u8\""),
            "a.b: a signal needs either `source`",
        ),
        (
            signal("type = \"f64\"\nsource = { constant = 1 }"),
            "unknown type `f64`, expected one of bool, u8",
        ),
        (
            signal("type = \"enum\"\nsource = { constant = 1 }"),
            "publishes an enum as its integer",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 300 }"),
            "a.b: 300 does not fit u8",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nmin = 0"),
            "a.b: `min` belongs to a parameter",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nunits = \"V\""),
            "line 7: unknown field `units`",
        ),
        (
            signal("type = \"u8\"\nsource = { script = \"x\" }"),
            "line 6: unknown variant `script`",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = [1, 2] }"),
            "constant lists values without a `length`",
        ),
        (
            signal("type = \"u8\"\nlength = 3\nsource = { constant = [1, 2] }"),
            "constant lists 2 values for a length of 3",
        ),
        (
            signal("type = \"u8\"\nlength = 0\nsource = { constant = 1 }"),
            "length must be from 1",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\noperations = [\"write\"]"),
            "a signal cannot be written",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\noperations = [\"invoke\"]"),
            "no procedures",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\noperations = [\"poke\"]"),
            "operations: unknown operation `poke`",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\noperations = [\"read\", \"read\"]"),
            "a.b: invalid duplicate operation",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nexpose = [\"write\"]"),
            "a.b does not support write",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nroles = [\"boss\"]"),
            "unknown role `boss`",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\npath = \"a..b\""),
            "invalid capability path",
        ),
        (
            signal(
                "type = \"u8\"\nsource = { constant = 1 }\nsubscriptions = [{ id = \"x\", acquisition = \"push\" }]",
            ),
            "subscription x: acquisition is poll or stream",
        ),
        (
            signal(
                "type = \"u8\"\nsource = { constant = 1 }\nsubscriptions = [{ id = \"x\", acquisition = \"poll\", max_rate_hz = 5000 }]",
            ),
            "subscription x: max_rate_hz must be from 1 to 1000",
        ),
        (
            signal(
                "type = \"u8\"\nsource = { constant = 1 }\nsubscriptions = [{ id = \"x\", acquisition = \"poll\" }, { id = \"y\", acquisition = \"poll\" }]",
            ),
            "a.b: invalid multiple mock polling routes",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nsubscriptions = []"),
            "invalid subscription routes",
        ),
        (
            signal("type = \"u8\"\nsource = { constant = 1 }\nfaults = [{ at_ms = 1 }]"),
            "either gap or fail",
        ),
        (
            signal(
                "type = \"u8\"\nsource = { constant = 1 }\nfaults = [{ gap = \"x\", every_ms = 1 }]",
            ),
            "needs a shorter for_ms",
        ),
        (
            signal("record = \"R\"\nfields = []"),
            "a record needs fields",
        ),
        (
            signal("record = \"R\"\nunit = \"V\"\nfields = []"),
            "`unit` belongs to the fields",
        ),
        (
            signal("record = \"R\"\nfields = [{ name = \"x\", type = \"u8\" }]"),
            "a.b: field x: a signal needs",
        ),
        (
            signal("record = \"R\"\nfields = [{ name = \"x\", id = \"y\", type = \"u8\" }]"),
            "field x: `id` applies to a whole signal",
        ),
        (
            signal(
                "record = \"R\"\nfields = [{ name = \"x\", type = \"u8\", source = { constant = 1 } }, { name = \"x\", type = \"u8\", source = { constant = 1 } }]",
            ),
            "duplicate field x",
        ),
        (
            signal(
                "record = \"R\"\nfields = [{ name = \"x.y\", type = \"u8\", source = { constant = 1 } }]",
            ),
            "invalid record field",
        ),
        (
            parameter("type = \"f32\""),
            "a.b: a parameter needs a `default`",
        ),
        (
            parameter("type = \"f32\"\ndefault = 1\nsource = { constant = 1 }"),
            "`source` belongs to a signal",
        ),
        (
            parameter("type = \"f32\"\ndefault = 1\nfaults = []"),
            "`faults` belongs to a signal",
        ),
        (
            parameter("type = \"f32\"\ndefault = 3\nmax = 2"),
            "default is outside min and max",
        ),
        (
            parameter("type = \"f32\"\ndefault = 3\nmin = 4\nmax = 2"),
            "min is above max",
        ),
        (
            parameter("type = \"i32\"\ndefault = 3\nmin = 1"),
            "support f32 and u64, not i32",
        ),
        (
            format!("{counted}{counted}"),
            "a.b: duplicate capability a.b",
        ),
        (
            format!("{counted}{}", parameter("type = \"u8\"\ndefault = 1")),
            "duplicate capability a.b",
        ),
        (
            "[peripherals.USART1]\nrx_overrun = \"a.b\"".into(),
            "peripherals.USART1 needs target.chip",
        ),
        ("[probe]\nspeed = 1".into(), "line 3: unknown field `probe`"),
        ("[[signals]\n".into(), "line 3: "),
    ] {
        let error = load(&body)
            .err()
            .unwrap_or_else(|| panic!("accepted {body}"));
        assert!(error.starts_with("invalid mock profile: "), "{error}");
        assert!(error.contains(message), "{body}\n{error}");
    }
    assert!(
        target("")
            .unwrap_err()
            .to_string()
            .contains("missing field `target`")
    );
    assert_eq!(target("x").unwrap_err().code(), "invalid_profile");
}

#[test]
fn peripheral_links_use_the_checks_of_a_firmware_image() {
    let links = |chip: &str, links: &str| {
        target(&format!(
            r#"
            [target]
            id = "a"
            chip = "{chip}"
            [[signals]]
            id = "level"
            type = "f32"
            source = {{ constant = 1 }}
            [[signals]]
            id = "count"
            type = "u32"
            source = {{ constant = 1 }}
            operations = ["subscribe"]
            [peripherals]
            {links}
            "#
        ))
        .map_err(|e| e.to_string())
    };
    // A custom key takes any type.
    assert!(links("STM32H723VG", "ADC1 = { supply = \"level\" }").is_ok());
    for (chip, rows, message) in [
        (
            "STM32H723VG",
            "USART1 = { rx_noise = \"level\", rx_overrun = \"none\" }",
            "USART1.rx_noise: level is not a readable u32. USART1.rx_overrun: no signal none",
        ),
        (
            "STM32H723VG",
            "USART1 = { rx_noise = \"count\" }",
            "count is not a readable u32",
        ),
        (
            "STM32H723VG",
            "usart1 = {}",
            "usart1: not a peripheral name",
        ),
        ("STM32H7", "", "STM32H7: not an STM32 part name"),
        ("RP2350", "UART0 = {}", "RP2350: not an STM32 part name"),
    ] {
        let error = links(chip, rows).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn hostile_sizes_are_refused_before_they_cost_anything() {
    let nested = |lengths: &[usize]| {
        let mut inner = String::from("type = \"u8\", source = { constant = 1 }");
        for (i, n) in lengths.iter().enumerate() {
            inner =
                format!("record = \"R\", length = {n}, fields = [{{ name = \"f{i}\", {inner} }}]");
        }
        let inner = inner.replacen("record = \"R\", ", "record = \"R\"\n", 1);
        let (head, rest) = inner.split_once(", fields").unwrap();
        load(&format!("[[signals]]\nid = \"a\"\n{head}\nfields{rest}"))
    };
    assert!(nested(&[16, 16]).is_ok());
    assert!(
        nested(&[4096, 4096, 4096, 4096, 4096, 4096])
            .unwrap_err()
            .contains("a: more than 4096 values")
    );
    assert!(nested(&[1; 9]).unwrap_err().contains("nest deeper"));

    let many = |n: usize, length: usize| {
        let rows: String = (0..n)
            .map(|i| {
                format!("[[signals]]\nid = \"s{i}\"\ntype = \"u8\"\nlength = {length}\nsource = {{ constant = 1 }}\n")
            })
            .collect();
        load(&rows).err()
    };
    assert_eq!(many(MAX_CAPABILITIES, 1), None);
    assert!(
        many(MAX_CAPABILITIES + 1, 1)
            .unwrap()
            .contains("1024 signals")
    );
    assert!(many(17, 4000).unwrap().contains("values in total"));

    let long = "x".repeat(MAX_BYTES);
    assert!(target(&long).unwrap_err().to_string().len() < 4 * MAX_MESSAGE);
    assert!(
        target(&format!("{long}x"))
            .unwrap_err()
            .to_string()
            .contains("more than 262144 bytes")
    );
    assert!(
        load(&format!("[[signals]]\nid = \"{}\"", "a".repeat(200)))
            .unwrap_err()
            .contains("1 to 128 bytes")
    );
    assert!(
        !load("[[signals]]\nid = \"\\u001b[31m\"")
            .unwrap_err()
            .contains('\u{1b}')
    );

    // Deep nesting has to fail within the stack of a service worker.
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            for n in [20, 79, 5_000] {
                let header = vec!["fields"; n].join(".");
                assert!(load(&format!("[[signals.{header}]]\nname = \"x\"")).is_err());
                let inline = "[{ fields = ".repeat(n);
                assert!(load(&format!("[[signals]]\nfields = {inline}")).is_err());
                let closed = format!("{}[]{}", "[{ fields = ".repeat(n), " }]".repeat(n));
                assert!(load(&format!("[[signals]]\nid = \"a\"\nfields = {closed}")).is_err());
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn files_are_read_up_to_the_limit() {
    let path = std::env::temp_dir().join(format!("verlet-profile-{}.toml", std::process::id()));
    std::fs::write(&path, PROPOSED).unwrap();
    assert_eq!(read(&path).unwrap(), PROPOSED);
    std::fs::write(&path, vec![b'#'; MAX_BYTES + 1]).unwrap();
    assert_eq!(read(&path).unwrap_err().kind(), io::ErrorKind::FileTooLarge);
    std::fs::write(&path, [0xff]).unwrap();
    assert_eq!(read(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(read(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
}
