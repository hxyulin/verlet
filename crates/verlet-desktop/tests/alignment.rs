use std::sync::Arc;
use verlet_core::{
    ClockSource, Descriptor, GapReason, Sample, ScalarType, Unit, Value, WatchEvent,
};
use verlet_desktop::{
    HISTORY_LIMIT, HISTORY_US,
    derived::{
        AlignedSeries,
        Alignment::{Exact, Previous},
        Break, Domain, End, Error, Formula, Kind, Match, Miss,
        Number::{Float, Integer},
        Program, Run, Snapshot,
    },
};

const DOMAIN: Domain = Domain {
    run: Run::Recording(1),
    clock: ClockSource::Target,
};
const HOLD: &[(&str, verlet_desktop::derived::Alignment)] =
    &[("cmd", Previous { max_age_us: 10_000 })];

fn compile(definitions: &[Formula<'_>]) -> Result<Program, Error> {
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    Program::compile_aligned(
        &[
            ("cmd", &speed, DOMAIN),
            ("m", &speed, DOMAIN),
            ("other", &speed, DOMAIN),
        ],
        definitions,
    )
}

fn samples(times: &[(u64, f32)], base: u64) -> Vec<WatchEvent> {
    times
        .iter()
        .enumerate()
        .map(|(i, &(ms, value))| {
            WatchEvent::Sample(Sample {
                time_us: ms * 1000,
                sequence: base + i as u64,
                value: Value::F32(value),
            })
        })
        .collect()
}

fn closed(events: &[WatchEvent]) -> Snapshot<'_> {
    Snapshot::new(DOMAIN, events, End::Drained)
}

fn miss(series: &AlignedSeries, i: usize) -> &Miss {
    let Err(Break::Alignment { input, reason }) = &series.observations[i].value else {
        panic!(
            "expected alignment break at {i}: {:?}",
            series.observations[i]
        );
    };
    assert_eq!(&**input, "cmd");
    reason
}

fn tracking() -> Program {
    compile(&[
        Formula::new("exact", "cmd - m").on("m", &[]),
        Formula::new("held", "cmd - m").on("m", HOLD),
        Formula::new("negative", "m - cmd").on("m", HOLD),
        Formula::new("change", "delta(held)"),
        Formula::new("rate", "derivative(held)"),
        Formula::new("level", "rms(held,1ms)"),
        Formula::new("own", "m"),
    ])
    .unwrap()
}

#[test]
fn tracking_error_matches_the_design_table_and_shares_position_maps() {
    let m = samples(
        &[
            (0, 8.),
            (5, 9.),
            (10, 11.),
            (20, 10.),
            (21, 10.),
            (25, 10.),
            (30, 11.),
            (35, 12.),
            (40, 13.),
            (45, 16.),
        ],
        100,
    );
    let mut cmd = samples(
        &[
            (0, 10.),
            (10, 12.),
            (25, 0.),
            (35, 15.),
            (35, 16.),
            (45, 20.),
            (70, 21.),
        ],
        42,
    );
    cmd[2] = WatchEvent::Gap {
        sequence: 44,
        time_us: 25_000,
        count: 1,
        reason: GapReason::LatePoll,
    };
    let p = tracking();
    assert_eq!(p.output("change").unwrap().inputs, ["cmd", "m"]);
    let out = p
        .evaluate_batch(
            &[("cmd", closed(&cmd)), ("m", closed(&m))],
            &["held", "exact", "negative", "change", "own"],
        )
        .unwrap();
    let (held, exact) = (&out["held"], &out["exact"]);
    assert_eq!(held.pending, 0);
    for (i, error) in [(0, 2.), (1, 1.), (2, 1.), (3, 2.), (9, 4.)] {
        assert_eq!(held.observations[i].value, Ok(Float(error)));
        assert_eq!(out["negative"].observations[i].value, Ok(Float(-error)));
        assert_eq!(held.observations[i].sequence, 100 + i as u64);
    }
    for i in [0, 2, 9] {
        assert_eq!(exact.observations[i], held.observations[i]);
    }
    for i in [1, 3, 4, 8] {
        assert_eq!(miss(exact, i), &Miss::NoMatch);
    }
    assert_eq!(miss(held, 4), &Miss::Stale { age_us: 11_000 });
    for result in [exact, held] {
        for i in [5, 6] {
            assert!(matches!(
                miss(result, i),
                Miss::Invalid {
                    sequence: 44,
                    cause: Break::Gap { count: 1, .. }
                }
            ));
        }
        assert_eq!(miss(result, 7), &Miss::Ambiguous);
    }
    assert_eq!(miss(held, 8), &Miss::Ambiguous);
    assert_eq!(
        held.matches[0].positions[3],
        Match::Sample {
            index: 1,
            age_us: 10_000
        }
    );
    assert_eq!(exact.matches[0].policy, Exact);
    for name in ["change", "negative"] {
        assert!(Arc::ptr_eq(
            &held.matches[0].positions,
            &out[name].matches[0].positions
        ));
    }
    assert!(out["own"].matches.is_empty());
    assert!(p.evaluate("m", &m, 0..m.len(), &["held"]).is_err());
}

#[test]
fn every_interleaving_has_the_same_decided_prefix_as_replay() {
    let m = samples(
        &[
            (0, 2.),
            (1, 3.),
            (2, 4.),
            (2, 5.),
            (4, 6.),
            (7, 7.),
            (12, 8.),
        ],
        25,
    );
    let cmd = samples(&[(0, 10.), (1, 11.), (1, 12.), (3, 13.), (7, 20.)], 0);
    let p = tracking();
    let keys = ["held", "exact", "change", "own"];
    let replay = p
        .evaluate_batch(&[("cmd", closed(&cmd)), ("m", closed(&m))], &keys)
        .unwrap();
    for i in 0..=m.len() {
        for j in 0..=cmd.len() {
            let out = p
                .evaluate_batch(
                    &[
                        ("m", Snapshot::new(DOMAIN, &m[..i], End::Live)),
                        ("cmd", Snapshot::new(DOMAIN, &cmd[..j], End::Live)),
                    ],
                    &keys,
                )
                .unwrap();
            for key in keys {
                let live = &out[key];
                let n = live.observations.len();
                let expected = if key == "own" {
                    i
                } else {
                    let watermark = [0, 0, 1, 1, 3, 7][j];
                    [0, 1, 2, 2, 4, 7, 12][..i]
                        .iter()
                        .filter(|&&t| t < watermark)
                        .count()
                };
                assert_eq!(n, expected, "{key} at {i}, {j}");
                assert_eq!(live.pending, i - n);
                assert_eq!(&*live.observations, &replay[key].observations[..n]);
                assert_eq!(&*live.break_before, &replay[key].break_before[..n]);
                for map in &live.matches {
                    assert_eq!(&map.positions[..n], &replay[key].matches[0].positions[..n]);
                    assert!(map.positions[n..].iter().all(|v| *v == Match::Pending));
                }
            }
        }
    }
    assert_eq!(replay["held"].observations[5].value, Ok(Float(13.)));
    assert_eq!(miss(&replay["held"], 6), &Miss::Ended(End::Drained));
}

#[test]
fn terminal_freeze_and_replay_edges_are_explicit() {
    let m = samples(&[(0, 1.), (5, 1.), (7, 1.), (8, 1.)], 0);
    let cmd = samples(&[(5, 9.), (7, 12.)], 4);
    let p = tracking();
    let run = |end, before_us| {
        let mut side = Snapshot::new(DOMAIN, &cmd, end);
        side.before_us = before_us;
        p.evaluate_batch(&[("cmd", side), ("m", closed(&m))], &["held"])
            .unwrap()
            .swap_remove("held")
            .unwrap()
    };
    let live = run(End::Live, None);
    assert_eq!(live.pending, 2);
    assert_eq!(miss(&live, 0), &Miss::NoMatch);
    let frozen = run(End::Frozen, None);
    assert_eq!(frozen.pending, 0);
    assert_eq!(miss(&frozen, 2), &Miss::Incomplete);
    for end in [End::Stopped, End::Failed("lost".into()), End::Drained] {
        let sealed = run(end.clone(), None);
        assert_eq!(sealed.observations[2].value, Ok(Float(11.)));
        assert_eq!(miss(&sealed, 3), &Miss::Ended(end));
    }
    let cropped = run(End::Next(7_000), Some(5_000));
    for i in 0..4 {
        assert_eq!(miss(&cropped, i), &Miss::Incomplete);
    }
    let bounded = run(End::Next(9_000), Some(4_000));
    assert_eq!(bounded.observations[3].value, Ok(Float(11.)));
}

#[test]
fn native_windows_precede_resampling_and_driver_windows_follow_it() {
    let m = samples(
        &[(0, 0.), (2, 0.), (4, 0.), (10, 0.), (10, 1.), (12, 1.)],
        0,
    );
    let cmd = samples(&[(0, 2.), (10, 8.), (20, 11.)], 50);
    let p = compile(&[
        Formula::new("before", "moving_mean(cmd,10ms) - m").on("m", HOLD),
        Formula::new("split", "smooth - m").on("m", HOLD),
        Formula::new("smooth", "moving_mean(cmd,10ms)"),
        Formula::new("after", "moving_mean(cmd - m,10ms)").on("m", HOLD),
        Formula::new("native", "delta(cmd)-delta(m)").on("m", HOLD),
        Formula::new("mixed", "delta(cmd-m)").on("m", HOLD),
        Formula::new("alias", "before"),
        Formula::new("level", "rms(cmd - m,10ms)").on("m", HOLD),
        Formula::new("rate", "derivative(cmd - m)").on("m", HOLD),
        Formula::new("rates", "derivative(cmd) - derivative(m)").on("m", HOLD),
    ])
    .unwrap();
    assert_eq!(p.output("after").unwrap().lookback_us, 20_000);
    assert_eq!(p.output("before").unwrap().lookback_us, 20_000);
    let mut driver = closed(&m);
    driver.visible = 3..6;
    let mut secondary = closed(&cmd);
    secondary.visible = 1..2;
    let out = p
        .evaluate_batch(
            &[("m", driver), ("cmd", secondary)],
            &[
                "before", "after", "split", "native", "mixed", "alias", "smooth", "level", "rate",
                "rates",
            ],
        )
        .unwrap();
    assert_eq!(out["level"].observations[0].value, Ok(Float(24_f64.sqrt())));
    assert_eq!(out["rate"].observations[0].value, Ok(Float(1000.)));
    assert_eq!(
        out["rate"].observations[1].value,
        Err(Break::NonPositiveInterval)
    );
    assert_eq!(out["rates"].observations[0].value, Ok(Float(600.)));
    assert_eq!(
        p.output("rate").unwrap().unit,
        Some("rad/s²".parse().unwrap())
    );
    assert_eq!(out["before"], out["split"]);
    assert!(Arc::ptr_eq(
        &out["before"].observations,
        &out["alias"].observations
    ));
    assert_eq!(out["smooth"].observations.len(), 1);
    assert_eq!(out["before"].observations[0].value, Ok(Float(8.)));
    assert_eq!(out["before"].observations[1].value, Ok(Float(7.)));
    assert_eq!(out["after"].observations[0].value, Ok(Float(4.)));
    assert_eq!(out["native"].observations[1].value, Ok(Float(5.)));
    assert_eq!(out["mixed"].observations[1].value, Ok(Float(-1.)));
    assert_eq!(
        out["mixed"].matches[0].positions[2],
        Match::Sample {
            index: 1,
            age_us: 2_000
        }
    );
}

#[test]
fn a_secondary_gap_between_matches_resets_mixed_state_without_losing_the_new_point() {
    let m = samples(&[(0, 2.), (10, 3.), (11, 3.)], 26);
    let mut cmd = samples(&[(0, 5.), (1, 0.), (10, 8.), (12, 10.)], 0);
    cmd[1] = WatchEvent::Gap {
        time_us: 1000,
        sequence: 1,
        count: 1,
        reason: GapReason::BufferOverrun,
    };
    let p = tracking();
    let evaluate = |end: End| {
        p.evaluate_batch(
            &[
                ("m", Snapshot::new(DOMAIN, &m, end.clone())),
                ("cmd", Snapshot::new(DOMAIN, &cmd, end)),
            ],
            &["held", "change", "own", "level", "rate"],
        )
        .unwrap()
    };
    let out = evaluate(End::Drained);
    for end in [End::Live, End::Frozen] {
        let batch = evaluate(end);
        for key in ["rate", "level"] {
            assert_eq!(batch[key], out[key]);
            assert_eq!(batch[key].observations[1].value, Err(Break::WarmingUp));
        }
    }
    assert_eq!(out["rate"].observations[2].value, Ok(Float(0.)));
    assert_eq!(out["level"].observations[2].value, Ok(Float(5.)));
    assert_eq!(&*out["held"].break_before, &[false, true, false]);
    assert_eq!(&*out["own"].break_before, &[false, false, false]);
    assert_eq!(out["held"].observations[1].value, Ok(Float(5.)));
    assert_eq!(out["change"].observations[1].value, Err(Break::WarmingUp));
    assert_eq!(out["change"].observations[2].value, Ok(Float(0.)));
}

#[test]
fn independent_outputs_dont_wait_for_unrelated_inputs_or_share_the_wrong_policy() {
    let p = compile(&[
        Formula::new("total", "cmd + other - m").on("m", HOLD),
        Formula::new("pair", "cmd - m").on("m", HOLD),
        Formula::new("reverse", "m - cmd").on("cmd", &[]),
        Formula::new("downstream", "moving_mean(pair, 1ms) + other").on("m", &[]),
        Formula::new("scaled", "total * 2"),
    ])
    .unwrap();
    let m = samples(&[(0, 1.), (1, 2.), (2, 3.), (3, 4.)], 2);
    let cmd = samples(&[(0, 10.), (2, 12.), (4, 14.)], 0);
    let other = samples(&[(0, 20.), (1, 22.), (2, 24.)], 99);
    let out = p
        .evaluate_batch(
            &[
                ("m", closed(&m)),
                ("cmd", closed(&cmd)),
                ("other", Snapshot::new(DOMAIN, &other, End::Live)),
            ],
            &["pair", "total", "reverse", "downstream", "scaled"],
        )
        .unwrap();
    assert_eq!(out["total"].pending, 2);
    assert_eq!(out["total"].observations[1].value, Ok(Float(30.)));
    assert_eq!(out["downstream"].pending, 2);
    assert_eq!(out["downstream"].observations[1].value, Ok(Float(30.)));
    assert_eq!(out["scaled"].observations[1].value, Ok(Float(60.)));
    assert_eq!(out["pair"].pending, 0);
    assert_eq!(out["pair"].observations[3].value, Ok(Float(8.)));
    assert_eq!(out["reverse"].observations.len(), 3);
    assert_eq!(out["reverse"].observations[1].value, Ok(Float(-9.)));
    let subset = p
        .evaluate_batch(&[("cmd", closed(&cmd)), ("m", closed(&m))], &["pair"])
        .unwrap();
    assert_eq!(subset["pair"], out["pair"]);
    let wait = p
        .evaluate_batch(
            &[
                ("cmd", closed(&cmd)),
                ("m", closed(&m)),
                ("other", Snapshot::new(DOMAIN, &[], End::Live)),
            ],
            &["scaled"],
        )
        .unwrap();
    assert_eq!(wait["scaled"].pending, 4);
    assert!(wait["scaled"].observations.is_empty());
}

#[test]
fn gaps_dominate_other_errors_and_invalid_transforms_cannot_reuse_older_values() {
    let p = compile(&[
        Formula::new("diff", "cmd-m").on("m", HOLD),
        Formula::new("rate", "delta(cmd)-m").on("m", HOLD),
    ])
    .unwrap();
    let mut cmd = samples(
        &[
            (0, 3.),
            (1, 6.),
            (2, f32::NAN),
            (4, 2.),
            (5, 0.),
            (5, 10.),
            (8, 4.),
        ],
        50,
    );
    cmd[4] = WatchEvent::Gap {
        sequence: 54,
        time_us: 5_000,
        count: 1,
        reason: GapReason::LatePoll,
    };
    let mut m = samples(
        &[
            (0, 1.),
            (1, 1.),
            (2, 1.),
            (3, 1.),
            (4, 1.),
            (5, 1.),
            (6, 1.),
            (7, 1.),
        ],
        0,
    );
    m[7] = WatchEvent::Gap {
        sequence: 7,
        time_us: 7_000,
        count: 9,
        reason: GapReason::BufferOverrun,
    };
    let out = p
        .evaluate_batch(
            &[("m", closed(&m)), ("cmd", closed(&cmd))],
            &["diff", "rate"],
        )
        .unwrap();
    assert_eq!(out["rate"].observations[1].value, Ok(Float(2.)));
    for key in ["diff", "rate"] {
        for i in [2, 3] {
            assert_eq!(
                miss(&out[key], i),
                &Miss::Invalid {
                    sequence: 52,
                    cause: Break::NonFinite
                }
            );
        }
        for i in [5, 6] {
            assert!(matches!(
                miss(&out[key], i),
                Miss::Invalid {
                    sequence: 54,
                    cause: Break::Gap { count: 1, .. }
                }
            ));
        }
        assert!(matches!(
            out[key].observations[7].value,
            Err(Break::Gap { count: 9, .. })
        ));
    }
    assert_eq!(
        miss(&out["rate"], 4),
        &Miss::Invalid {
            sequence: 53,
            cause: Break::WarmingUp
        }
    );
}

#[test]
fn exact_counter_difference_near_the_timestamp_and_integer_limits() {
    let d = Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count);
    let p = Program::compile_aligned(
        &[("cmd", &d, DOMAIN), ("m", &d, DOMAIN)],
        &[Formula::new("counts", "cmd-m").on("m", HOLD)],
    )
    .unwrap();
    assert_eq!(p.output("counts").unwrap().kind, Kind::Integer);
    let sample = |sequence, time_us, value| {
        WatchEvent::Sample(Sample {
            sequence,
            time_us,
            value: Value::U64(value),
        })
    };
    let cmd = [sample(8, u64::MAX - 1, u64::MAX), sample(9, u64::MAX, 0)];
    let m = [
        sample(78, u64::MAX - 1, u64::MAX - 1),
        sample(79, u64::MAX, u64::MAX),
    ];
    let out = p
        .evaluate_batch(&[("m", closed(&m)), ("cmd", closed(&cmd))], &["counts"])
        .unwrap();
    assert_eq!(out["counts"].observations[0].value, Ok(Integer(1)));
    assert_eq!(
        out["counts"].observations[1].value,
        Ok(Integer(-i128::from(u64::MAX)))
    );
}

#[test]
fn invalid_configurations_fail_before_evaluation() {
    let f = Formula::new("err", "cmd-m");
    for invalid in [
        f,
        f.on("other", &[]),
        f.on("m", &[("m", Exact)]),
        f.on("m", &[("other", Exact)]),
        f.on("m", &[("cmd", Exact), ("cmd", Exact)]),
        f.on("m", &[("cmd", Previous { max_age_us: 0 })]),
        f.on(
            "m",
            &[(
                "cmd",
                Previous {
                    max_age_us: HISTORY_US + 1,
                },
            )],
        ),
        Formula::new("err", "moving_mean(cmd-m,10s)").on("m", HOLD),
        Formula::new("err", "moving_mean(cmd,10s)-m").on("m", HOLD),
        Formula::new("err", "abs(m)").on("m", &[]),
        Formula::new("err", "cmd*m").on("m", &[]),
    ] {
        assert!(compile(&[invalid]).is_err(), "{invalid:?}");
    }
    let err = f.on("m", HOLD);
    assert!(compile(&[Formula::new("twice", "err-cmd").on("cmd", &[]), err]).is_err());
    assert!(compile(&[Formula::new("again", "abs(err)").on("m", HOLD), err]).is_err());
    let untyped = Descriptor::scalar(ScalarType::F32);
    let d = untyped.clone().with_unit(Unit::Count);
    for domain in [
        Domain {
            run: Run::Recording(2),
            ..DOMAIN
        },
        Domain {
            clock: ClockSource::Host,
            ..DOMAIN
        },
    ] {
        assert!(
            Program::compile_aligned(&[("cmd", &d, DOMAIN), ("m", &d, domain)], &[err]).is_err()
        );
    }
    assert!(
        Program::compile_aligned(
            &[("cmd", &untyped, DOMAIN), ("m", &untyped, DOMAIN)],
            &[err]
        )
        .is_err()
    );
    let rpm = untyped.with_unit("rpm".parse().unwrap());
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let inputs = [("cmd", &rpm, DOMAIN), ("m", &speed, DOMAIN)];
    assert!(Program::compile_aligned(&inputs, &[err]).is_err());
    assert!(
        Program::compile_aligned(
            &inputs,
            &[Formula::new("ok", r#"convert(cmd,"rad/s")-m"#).on("m", HOLD)]
        )
        .is_ok()
    );
}

#[test]
fn standalone_derivative_reports_a_clock_reset_in_a_batch() {
    let p = compile(&[Formula::new("rate", "derivative(m)")]).unwrap();
    let m = samples(&[(2, 1.), (1, 2.), (3, 4.)], 0);
    let out = p.evaluate_batch(&[("m", closed(&m))], &["rate"]).unwrap();
    assert_eq!(
        out["rate"].observations[1].value,
        Err(Break::NonPositiveInterval)
    );
    assert_eq!(out["rate"].observations[2].value, Ok(Float(1000.)));
}

#[test]
fn rejects_clock_resets_mismatched_snapshots_and_unbounded_histories() {
    let p = tracking();
    let m = samples(&[(0, 1.)], 0);
    let check = |cmd: Snapshot<'_>| p.evaluate_batch(&[("m", closed(&m)), ("cmd", cmd)], &["held"]);
    let mut cmd = closed(&m);
    cmd.domain.run = Run::Recording(2);
    assert!(check(cmd).is_err());
    assert!(check(closed(&samples(&[(2, 1.), (1, 2.)], 0))).is_err());
    let mut clipped = closed(&m);
    clipped.before_us = Some(1);
    assert!(check(clipped).is_err());
    assert!(check(Snapshot::new(DOMAIN, &samples(&[(2, 1.)], 0), End::Next(0))).is_err());
    assert!(matches!(
        check(closed(&vec![m[0].clone(); HISTORY_LIMIT + 1])),
        Err(Error::Range)
    ));
    assert!(p.evaluate_batch(&[("m", closed(&m))], &["held"]).is_err());
    assert!(
        p.evaluate_batch(&[("m", closed(&m)), ("m", closed(&m))], &["own"])
            .is_err()
    );
    let mut visible = closed(&m);
    visible.visible = 0..2;
    assert!(matches!(check(visible), Err(Error::Range)));
}

#[test]
fn cropping_the_driver_preserves_warmup_and_can_hide_the_entire_settled_prefix() {
    let p = tracking();
    let m = samples(&[(0, 1.), (1, 2.), (2, 3.), (3, 4.)], 0);
    let cmd = samples(&[(0, 5.), (2, 7.)], 18);
    let run = |visible| {
        let mut driver = closed(&m);
        driver.visible = visible;
        p.evaluate_batch(
            &[
                ("m", driver),
                ("cmd", Snapshot::new(DOMAIN, &cmd, End::Live)),
            ],
            &["change"],
        )
        .unwrap()
        .swap_remove("change")
        .unwrap()
    };
    let cropped = run(1..4);
    assert_eq!(cropped.observations[0].value, Ok(Float(-1.)));
    assert_eq!(cropped.pending, 2);
    assert_eq!(
        cropped.matches[0].positions[0],
        Match::Sample {
            index: 0,
            age_us: 1000
        }
    );
    let tail = run(3..4);
    assert!(tail.observations.is_empty());
    assert_eq!(tail.pending, 1);
    assert_eq!(&*tail.matches[0].positions, &[Match::Pending]);
    let empty = run(4..4);
    assert_eq!(empty.pending, 0);
    assert!(empty.matches[0].positions.is_empty());
}
