use verlet_core::{Descriptor, GapReason, Sample, ScalarType, Unit, Value, WatchEvent};
use verlet_desktop::{
    HISTORY_LIMIT,
    derived::{
        Break, Error, Kind,
        Number::{Float, Integer},
        Program,
    },
};

fn sample(sequence: u64, time_us: u64, value: Value) -> WatchEvent {
    WatchEvent::Sample(Sample {
        sequence,
        time_us,
        value,
    })
}

fn readings(values: &[f32]) -> Vec<WatchEvent> {
    values
        .iter()
        .enumerate()
        .map(|(i, &v)| sample(i as u64, i as u64 * 10_000, Value::F32(v)))
        .collect()
}

fn speed(defs: &[(&str, &str)]) -> Program {
    let descriptor = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    Program::compile(&[("speed", &descriptor)], defs).unwrap()
}

#[test]
fn residual_reuses_the_same_timeline_and_gap_as_its_inputs() {
    let program = speed(&[
        ("ripple", "speed - smooth"),
        ("smooth", "moving_mean(speed, 30ms)"),
        ("alias", "smooth"),
    ]);
    let meta = program.output("ripple").unwrap();
    assert_eq!(meta.driver, "speed");
    assert_eq!(meta.unit, Some(Unit::RadiansPerSecond));
    assert_eq!(meta.lookback_us, 30_000);
    assert_eq!(meta.kind, Kind::Float);
    let mut events = readings(&[0., 2., 4., 6., 0., 8., 10., 12., 14.]);
    events[4] = WatchEvent::Gap {
        sequence: 4,
        time_us: 40_000,
        count: 3,
        reason: GapReason::Source("lost".into()),
    };
    for e in &mut events[5..] {
        if let WatchEvent::Sample(s) = e {
            s.sequence += 2;
        }
    }
    let out = program
        .evaluate(
            "speed",
            &events,
            0..9,
            &["smooth", "alias", "ripple", "smooth"],
        )
        .unwrap();
    assert_eq!(out.len(), 3);
    assert!(std::sync::Arc::ptr_eq(&out["alias"], &out["smooth"]));
    assert_eq!(out["smooth"][3].value, Ok(Float(4.)));
    assert_eq!(out["smooth"][8].value, Ok(Float(12.)));
    let ripple = &out["ripple"];
    assert_eq!(ripple.len(), events.len());
    assert_eq!((ripple[8].sequence, ripple[8].time_us), (10, 80_000));
    for (i, point) in ripple.iter().enumerate() {
        let expected = match i {
            3 | 8 => Ok(Float(2.)),
            4 => Err(Break::Gap {
                count: 3,
                reason: GapReason::Source("lost".into()).into(),
            }),
            _ => Err(Break::WarmingUp),
        };
        assert_eq!(point.value, expected, "sample {i}");
    }
}

#[test]
fn precedence_conversion_and_quoted_custom_keys() {
    let d = Descriptor::scalar(ScalarType::F32).with_unit("A".parse().unwrap());
    let program = Program::compile(
        &[("left wheel", &d)],
        &[
            ("ma", r#"convert(ref("left wheel"), "mA")"#),
            ("amps", r#"convert(ma, "A")"#),
            ("bias", "offset(-abs(amps), 1+2*3) * (1 + .5) / 2 / 3"),
            ("other", "2 * -amps + amps * 5e-1"),
        ],
    )
    .unwrap();
    assert_eq!(
        program
            .output("ma")
            .unwrap()
            .unit
            .as_ref()
            .unwrap()
            .to_string(),
        "mA"
    );
    let out = program
        .evaluate(
            "left wheel",
            &readings(&[-3.]),
            0..1,
            &["ma", "bias", "other"],
        )
        .unwrap();
    assert_eq!(out["ma"][0].value, Ok(Float(-3000.)));
    assert_eq!(out["bias"][0].value, Ok(Float(1.)));
    assert_eq!(out["other"][0].value, Ok(Float(4.5)));
    let angular = speed(&[
        ("rpm", r#"convert(speed,"rpm")"#),
        ("back", r#"convert(rpm,"rad/s")"#),
    ]);
    let out = angular
        .evaluate("speed", &readings(&[1.]), 0..1, &["rpm", "back"])
        .unwrap();
    assert_eq!(out["rpm"][0].value, Ok(Float(60. / std::f64::consts::TAU)));
    assert!(matches!(out["back"][0].value,Ok(Float(x)) if (x-1.).abs()<1e-12));
}

#[test]
fn checked_counter_math_precedes_explicit_rounding() {
    let count = Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count);
    let inputs = [("n", &count)];
    for expr in [
        "n*0.01",
        "n/2",
        "moving_mean(n, 1s)",
        "n+float(n)",
        "offset(n, 0.5)",
    ] {
        let err = Program::compile(&inputs, &[("out", expr)]).unwrap_err();
        assert!(err.to_string().contains("float("), "{expr}: {err}");
    }
    let p = Program::compile(
        &inputs,
        &[
            ("step", "delta(n)"),
            ("converted", "float(step) * 0.25"),
            ("rounded", "delta(float(n))"),
            ("doubled", "2 * n"),
            ("too_big", "n * 18446744073709551615"),
            ("next", "delta(too_big)"),
        ],
    )
    .unwrap();
    assert_eq!(p.output("step").unwrap().kind, Kind::Integer);
    let events: Vec<_> = [u64::MAX, u64::MAX - 1, 1, 2]
        .into_iter()
        .enumerate()
        .map(|(i, n)| sample(i as u64, u64::MAX - 1, Value::U64(n)))
        .collect();
    let out = p
        .evaluate(
            "n",
            &events,
            1..4,
            &["step", "converted", "rounded", "doubled", "too_big", "next"],
        )
        .unwrap();
    assert_eq!(out["step"][0].value, Ok(Integer(-1)));
    assert_eq!(out["converted"][0].value, Ok(Float(-0.25)));
    assert_eq!(out["rounded"][0].value, Ok(Float(0.)));
    assert_eq!(
        out["doubled"][0].value,
        Ok(Integer(2 * i128::from(u64::MAX - 1)))
    );
    assert_eq!(out["too_big"][0].value, Err(Break::Overflow));
    assert_eq!(out["next"][1].value, Err(Break::WarmingUp));
    assert_eq!(out["next"][2].value, Ok(Integer(u64::MAX.into())));
}

#[test]
fn windows_use_source_time_with_duplicates_and_irregular_spacing() {
    let d = Descriptor::scalar(ScalarType::I16);
    let p = Program::compile(
        &[("x", &d)],
        &[
            ("avg", "moving_mean(x,0.00001s)"),
            ("res", "x - avg"),
            ("level", "rms(x,10us)"),
        ],
    )
    .unwrap();
    let events: Vec<_> = [1, 6, 11, 11, 16, 100]
        .into_iter()
        .enumerate()
        .map(|(i, t)| sample(i as u64, t, Value::I16(i as i16 * 6)))
        .collect();
    let out = p
        .evaluate("x", &events, 2..6, &["avg", "res", "level"])
        .unwrap();
    assert_eq!(
        out["avg"]
            .iter()
            .map(|s| s.value.clone())
            .collect::<Vec<_>>(),
        [
            Ok(Float(9.)),
            Ok(Float(12.)),
            Ok(Float(18.)),
            Ok(Float(30.))
        ]
    );
    assert_eq!(out["res"][1].value, Ok(Float(6.)));
    assert_eq!(out["level"][1].value, Ok(Float(168_f64.sqrt())));
    assert_eq!(out["level"][3].value, Ok(Float(30.)));
}

#[test]
fn independent_snapshots_warm_up_before_cropping_and_reset_at_discontinuities() {
    let p = speed(&[
        ("mean", "moving_mean(speed,10ms)"),
        ("nested", "moving_mean(delta(mean),0.01s)"),
    ]);
    let events = readings(&[0., 2., 4., 10., 12., 16., 18.]);
    assert_eq!(p.output("nested").unwrap().lookback_us, 20_000);
    let get = |window| p.evaluate("speed", &events, window, &["nested"]).unwrap();
    let all = get(0..events.len());
    assert_eq!(all["nested"][2].value, Err(Break::WarmingUp));
    assert_eq!(all["nested"][3].value, Ok(Float(6.)));
    for start in (0..events.len()).rev() {
        assert_eq!(
            &*get(start..start + 1)["nested"],
            &all["nested"][start..start + 1]
        );
    }
    let broken = [
        sample(1, 10_000, Value::F32(1.)),
        sample(3, 20_000, Value::F32(2.)),
        sample(4, 30_000, Value::F32(3.)),
        sample(5, 0, Value::F32(4.)),
        sample(6, 10_000, Value::F32(f32::NAN)),
        sample(7, 20_000, Value::F32(5.)),
        sample(8, 30_000, Value::F32(6.)),
    ];
    let result = p.evaluate("speed", &broken, 0..7, &["mean"]).unwrap();
    let expected = [
        Err(Break::WarmingUp),
        Err(Break::WarmingUp),
        Ok(Float(3.)),
        Err(Break::WarmingUp),
        Err(Break::NonFinite),
        Err(Break::WarmingUp),
        Ok(Float(6.)),
    ];
    for (point, value) in result["mean"].iter().zip(expected) {
        assert_eq!(point.value, value);
    }
}

#[test]
fn bounds_are_enforced_before_running_untrusted_expressions() {
    let raw = Descriptor::scalar(ScalarType::F32);
    let inputs = [("s", &raw), ("t", &raw)];
    let valid = Program::compile(&inputs, &[("out", "abs(s)")]).unwrap();
    let invalid = [
        "",
        "1+2",
        "abs()",
        "s+1",
        "t-s",
        "s*s",
        "s/s",
        "2/s",
        "s/(1-1)",
        "s * 1e999",
        "s*.",
        "offset(s, t)",
        "ref(\"absent\")",
        "s+",
        "s*1e",
        "delta(s,1)",
        "derivative(s,1)",
        "rms(s)",
        "rms(s,0ms)",
        "rms(moving_mean(s,1us),10s)",
        "speed(s)",
        "sqrt(s)",
        "moving_mean(s,0ms)",
        "moving_mean(s,-1s)",
        "moving_mean(s,0.0001ms)",
        "moving_mean(s,11s)",
        "moving_mean(moving_mean(s,1us),10s)",
        "moving_mean(s,10hz)",
        "convert(s,\"rpm\")",
        "s; run()",
        "s * 2 3",
        "s + ☃",
        "s + ref(\"no",
    ];
    for text in invalid {
        assert!(
            Program::compile(&inputs, &[("out", text)]).is_err(),
            "accepted {text:?}"
        );
    }
    assert!(Program::compile(&inputs, &[("s", "t")]).is_err());
    assert!(Program::compile(&inputs, &[("a", "s"), ("a", "t")]).is_err());
    let cycle =
        Program::compile(&inputs, &[("a", "b"), ("b", "c"), ("c", "delta(a)")]).unwrap_err();
    assert!(cycle.to_string().contains("a → b → c → a"));
    let deeply_nested = format!("{}s{}", "(".repeat(10_000), ")".repeat(10_000));
    assert!(Program::compile(&inputs, &[("x", &deeply_nested)]).is_err());
    let long = "s+".repeat(256) + "s";
    assert!(Program::compile(&inputs, &[("x", &long)]).is_err());
    let defs: Vec<_> = (0..33).map(|i| format!("x{i}")).collect();
    let many: Vec<_> = defs.iter().map(|s| (s.as_str(), "s")).collect();
    assert!(Program::compile(&inputs, &many).is_err());
    assert_eq!(
        valid
            .evaluate("s", &readings(&[-3.]), 0..1, &["out"])
            .unwrap()["out"][0]
            .value,
        Ok(Float(3.))
    );
}

#[test]
fn rejects_mismatched_driver_types_units_and_output_requests() {
    let d = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let b = Descriptor::scalar(ScalarType::Bool);
    let inputs = [("s", &d), ("b", &b), ("t", &d)];
    for expr in [
        "b",
        "float(b)",
        "s-t",
        r#"s-convert(s,"rpm")"#,
        r#"convert(s,"mA")"#,
    ] {
        assert!(Program::compile(&inputs, &[("a", expr)]).is_err(), "{expr}");
    }
    let p = Program::compile(&inputs, &[("a", "s"), ("other", "t")]).unwrap();
    assert!(p.evaluate("s", &readings(&[1.]), 0..1, &["other"]).is_err());
    assert!(p.evaluate("s", &[], 0..0, &["missing"]).is_err());
    assert!(
        p.evaluate("s", &[sample(0, 0, Value::U32(3))], 0..1, &["a"])
            .is_err()
    );
    assert!(p.evaluate("s", &[], 0..0, &["a"]).unwrap()["a"].is_empty());
}

#[test]
fn bounded_history_prioritizes_visible_samples_over_warm_up() {
    let p = speed(&[("d", "delta(speed)")]);
    let events = readings(&vec![1.; HISTORY_LIMIT + 1]);
    assert!(matches!(
        p.evaluate("speed", &events, 0..events.len(), &["d"]),
        Err(Error::Range)
    ));
    let full = p
        .evaluate("speed", &events, 1..events.len(), &["d"])
        .unwrap();
    assert_eq!(full["d"][0].value, Err(Break::WarmingUp));
    let zoomed = p.evaluate("speed", &events, 1..3, &["d"]).unwrap();
    assert_eq!(zoomed["d"][0].value, Ok(Float(0.)));
}

#[test]
fn rolling_sum_recovers_small_values_as_an_excursion_leaves_the_window() {
    let p = speed(&[
        ("avg", "moving_mean(speed,20ms)"),
        ("scaled", "speed * 1e290"),
    ]);
    let events = readings(&[0., 1e30, 2., 4.]);
    let out = p
        .evaluate("speed", &events, 0..4, &["avg", "scaled"])
        .unwrap();
    assert_eq!(out["scaled"][1].value, Err(Break::NonFinite));
    assert_eq!(out["avg"][3].value, Ok(Float(3.)));
    assert_eq!(out["scaled"][2].value, Ok(Float(2e290)));
}

#[test]
fn validates_depth_across_definitions_and_converts_decimal_durations_exactly() {
    let d = Descriptor::scalar(ScalarType::U8);
    let inputs = [("x", &d)];
    let nested = format!("{}x{}", "abs(".repeat(31), ")".repeat(31));
    assert!(Program::compile(&inputs, &[("a", &nested)]).is_ok());
    assert!(Program::compile(&inputs, &[("a", &nested), ("b", "delta(a)")]).is_err());
    for (duration, us) in [
        ("10.000000s", 10_000_000),
        ("0.001ms", 1),
        ("1.000us", 1),
        (".01s", 10_000),
    ] {
        let expression = format!("moving_mean(x,{duration})");
        let p = Program::compile(&inputs, &[("a", &expression)]).unwrap();
        assert_eq!(p.output("a").unwrap().lookback_us, us);
    }
    for duration in ["0.00000099999999999999s", "1.01us", "0.000ms"] {
        let expression = format!("moving_mean(x,{duration})");
        assert!(Program::compile(&inputs, &[("a", &expression)]).is_err());
    }
}

#[test]
fn named_outputs_share_work_without_crossing_driver_boundaries() {
    let a = Descriptor::scalar(ScalarType::I8);
    let b = Descriptor::scalar(ScalarType::U32);
    let p = Program::compile(
        &[("a", &a), ("b", &b)],
        &[
            ("other", "delta(b)"),
            ("twice", "a+a"),
            ("double", "twice"),
            ("both", "twice+double"),
        ],
    )
    .unwrap();
    let events = [sample(0, 0, Value::I8(i8::MIN))];
    let out = p
        .evaluate("a", &events, 0..1, &["both", "twice", "double"])
        .unwrap();
    assert_eq!(out["both"][0].value, Ok(Integer(-512)));
    assert!(std::sync::Arc::ptr_eq(&out["double"], &out["twice"]));
    assert!(!out.contains_key("other"));
}

#[test]
fn rms_recovers_after_excursions_and_matches_fresh_windows() {
    let p = speed(&[("level", "rms(speed,250ms)")]);
    let meta = p.output("level").unwrap();
    assert_eq!(meta.unit, Some(Unit::RadiansPerSecond));
    assert_eq!(meta.lookback_us, 250_000);
    let mut values = vec![-3.; HISTORY_LIMIT];
    for chunk in values.as_chunks_mut::<101>().0 {
        chunk[1] = 1e30;
        chunk[2] = 1e15;
        chunk[3] = 4.;
    }
    let events = readings(&values);
    let out = p
        .evaluate("speed", &events, 0..events.len(), &["level"])
        .unwrap();
    assert_eq!(out["level"][24].value, Err(Break::WarmingUp));
    for (point, window) in out["level"][25..].iter().zip(values[1..].windows(25)) {
        let expected = (window.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / 25.).sqrt();
        let Ok(Float(actual)) = point.value else {
            panic!("{point:?}")
        };
        assert!(
            (actual - expected).abs() <= expected * 1e-14,
            "{point:?} expected {expected}"
        );
    }
}

#[test]
fn rms_rejects_implicit_rounding_and_restarts_after_overflow() {
    let raw = Descriptor::scalar(ScalarType::U64);
    assert!(Program::compile(&[("x", &raw)], &[("a", "rms(x,1s)")]).is_err());
    let p = speed(&[("level", "rms(speed * 1e150,10ms)")]);
    let events = readings(&[1., 1e10, 2., -3.]);
    let out = p.evaluate("speed", &events, 0..4, &["level"]).unwrap();
    assert_eq!(out["level"][1].value, Err(Break::NonFinite));
    assert_eq!(out["level"][2].value, Err(Break::WarmingUp));
    assert!(matches!(out["level"][3].value, Ok(Float(x)) if (x / 3e150 - 1.).abs() < 1e-14));

    let p = speed(&[("level", "rms(speed * 1e154,20ms)")]);
    let events = readings(&[0., 1., 1.]);
    let out = p.evaluate("speed", &events, 0..3, &["level"]).unwrap();
    assert_eq!(out["level"][2].value, Err(Break::NonFinite));
}

#[test]
fn derivative_subtracts_wide_counters_first_and_checks_source_intervals() {
    let raw = Descriptor::scalar(ScalarType::U64).with_unit("ticks".parse().unwrap());
    let p = Program::compile(&[("x", &raw)], &[("rate", "derivative(x)")]).unwrap();
    let meta = p.output("rate").unwrap();
    assert_eq!(meta.kind, Kind::Float);
    assert_eq!(meta.unit, Some("ticks/s".parse().unwrap()));
    let events: Vec<_> = [(0, 0), (1, 250), (2, 250), (3, 100), (4, 600), (6, 700)]
        .into_iter()
        .map(|(i, t)| sample(i, t, Value::U64(u64::MAX - i)))
        .collect();
    let out = p.evaluate("x", &events, 1..6, &["rate"]).unwrap();
    assert_eq!(out["rate"][0].value, Ok(Float(-4000.)));
    assert_eq!(out["rate"][1].value, Err(Break::NonPositiveInterval));
    assert_eq!(out["rate"][2].value, Err(Break::NonPositiveInterval));
    assert_eq!(out["rate"][3].value, Ok(Float(-2000.)));
    assert_eq!(out["rate"][4].value, Err(Break::WarmingUp));
}
