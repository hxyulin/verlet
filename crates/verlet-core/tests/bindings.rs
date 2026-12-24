use verlet_core::{
    Acquisition, Availability, Binding, Capability, CapabilityId, ClockSource, Descriptor, Error,
    Field, GapReason, MockHandlers, MockTarget, Operation, Role, Sample, ScalarType, Selector,
    Signature, SourceError, Value, Watch, WatchEvent, WatchOptions,
};

fn id() -> CapabilityId {
    "motor.state".parse().unwrap()
}

fn routes() -> [Binding; 2] {
    [
        Binding::poll("memory".parse().unwrap(), 100, ClockSource::Host),
        Binding::stream("telemetry".parse().unwrap(), 1000, ClockSource::Target),
    ]
}

fn state(speed: u64) -> Value {
    Value::Record([("speed".into(), Value::U64(speed))].into())
}

fn board(bindings: [Binding; 2]) -> Result<MockTarget, Error> {
    let mut target = MockTarget::new("bench".parse()?);
    let ty = Descriptor::record(
        "State",
        vec![Field::new("speed", Descriptor::scalar(ScalarType::U64))],
    );
    target.add_capability(
        Capability::new(
            id(),
            vec![Role::Signal],
            vec![Signature::Read(ty.clone()), Signature::Subscribe(ty)],
        ),
        &[Operation::Read, Operation::Subscribe],
        MockHandlers::default()
            .sample(|us| Ok(state(us)))
            .subscriptions(bindings),
    )?;
    Ok(target)
}

fn sample(watch: &mut Watch) -> Sample {
    let Some(WatchEvent::Sample(s)) = watch.poll().unwrap() else {
        panic!("expected sample")
    };
    s
}

#[test]
fn resolution_respects_rate_clock_priority_and_explicit_binding() {
    let target = board(routes()).unwrap();
    let session = target.open().unwrap();
    let slow = session.watch(&id(), 100).unwrap();
    assert_eq!(slow.binding().id.as_str(), "memory");
    assert_eq!(slow.clock_source(), ClockSource::Host);
    assert_eq!(slow.acquisition(), Acquisition::Poll);
    let fast = session.watch(&id(), 101).unwrap();
    assert_eq!(fast.binding().id.as_str(), "telemetry");
    assert_eq!(fast.acquisition(), Acquisition::Stream);
    let require_target = WatchOptions::new(100).clock(ClockSource::Target);
    assert_eq!(
        session
            .watch_with(&id(), &[], require_target)
            .unwrap()
            .binding(),
        fast.binding()
    );
    for (name, hz, code) in [
        ("memory", 101, "invalid_rate"),
        ("missing", 10, "unknown_binding"),
        ("telemetry", 1001, "invalid_rate"),
    ] {
        let options = WatchOptions::new(hz).binding(name.parse().unwrap());
        assert_eq!(
            session.watch_with(&id(), &[], options).unwrap_err().code(),
            code
        );
    }
    let options = WatchOptions::new(100)
        .binding("memory".parse().unwrap())
        .clock(ClockSource::Target);
    assert_eq!(
        session.watch_with(&id(), &[], options).unwrap_err().code(),
        "clock_mismatch"
    );
}

#[test]
fn stopping_one_watch_freezes_its_tail_even_if_a_sibling_keeps_sampling() {
    let target = board(routes()).unwrap();
    let session = target.open().unwrap();
    let watch = || {
        session
            .watch_with(
                &id(),
                &[],
                WatchOptions::new(100).binding("telemetry".parse().unwrap()),
            )
            .unwrap()
    };
    let mut fast = watch();
    let mut slow = watch();
    let mut live = watch();
    let stream = target.stream(&live).unwrap();
    stream.push(0, state(0)).unwrap();
    stream.gap(1, 3, "missing").unwrap();
    fast.stop_after_pending();
    slow.stop_after_pending();
    stream.push(4, state(4)).unwrap();
    fast.stop_after_pending();
    assert_eq!(sample(&mut fast).sequence, 0);
    assert!(matches!(
        fast.poll().unwrap(),
        Some(WatchEvent::Gap { count: 3, .. })
    ));
    assert_eq!(fast.poll(), Ok(None));
    for n in 5..100 {
        stream.push(n, state(n)).unwrap();
    }
    // The lost range extends beyond the cutoff. Do not count later losses.
    assert!(matches!(
        slow.poll().unwrap(),
        Some(WatchEvent::Gap {
            count: 4,
            reason: GapReason::BufferOverrun,
            ..
        })
    ));
    assert_eq!(slow.poll(), Ok(None));
    let mut last = None;
    while let Some(event) = live.poll().unwrap() {
        last = Some(event);
    }
    assert!(matches!(last, Some(WatchEvent::Sample(s)) if s.value == state(99)));
}

#[test]
fn pushed_frames_and_polled_values_keep_separate_history_and_failures() {
    let mut target = board(routes()).unwrap();
    let session = target.open().unwrap();
    let mut poll = session.watch(&id(), 100).unwrap();
    let options = WatchOptions::new(100).binding("telemetry".parse().unwrap());
    let mut capture = session.watch_with(&id(), &[], options.clone()).unwrap();
    let stream = target.stream(&capture).unwrap();
    assert_eq!(capture.next_due_us(), None);
    assert!(target.stream(&poll).is_err());
    assert!(board(routes()).unwrap().stream(&capture).is_err());
    target.sample_due();
    assert_eq!(sample(&mut poll).value, state(0));
    assert_eq!(capture.poll(), Ok(None));
    stream.push(75, state(1)).unwrap();
    let mut speed = target
        .open()
        .unwrap()
        .watch_with(&id(), &[Selector::Field("speed".into())], options.clone())
        .unwrap();
    assert_eq!(speed.poll(), Ok(None));
    stream.push(9500, state(2)).unwrap();
    assert_eq!(sample(&mut capture).time_us, 75);
    assert_eq!(
        sample(&mut capture),
        Sample {
            sequence: 1,
            time_us: 9500,
            value: state(2)
        }
    );
    assert_eq!(
        sample(&mut speed),
        Sample {
            sequence: 0,
            time_us: 9500,
            value: Value::U64(2)
        }
    );
    assert_eq!(session.read(&id()).unwrap().value, state(0));
    drop(capture);
    stream.gap(10500, 3, "lost frames").unwrap();
    stream.fail("link lost").unwrap();
    assert_eq!(
        speed.poll(),
        Ok(Some(WatchEvent::Gap {
            sequence: 1,
            time_us: 10500,
            count: 3,
            reason: GapReason::Source("lost frames".into())
        }))
    );
    assert_eq!(
        speed.poll(),
        Err(Error::Source(SourceError::Failed("link lost".into())))
    );
    assert_eq!(speed.poll(), Ok(None));
    target.advance_us(10_000).unwrap();
    target.sample_due();
    assert_eq!(sample(&mut poll).value, state(10_000));
    let mut replacement = session.watch_with(&id(), &[], options).unwrap();
    assert!(stream.push(12500, state(3)).is_err());
    assert_eq!(replacement.poll(), Ok(None));
}

#[test]
fn blocked_routes_are_skipped_unless_pinned_and_discovery_keeps_both() {
    let mut bindings = routes();
    bindings[0].status = Availability::Blocked("probe busy".into());
    let target = board(bindings.clone()).unwrap();
    let session = target.open().unwrap();
    assert_eq!(&session.bindings(&id())[1..], &bindings);
    let automatic = session.watch(&id(), 10).unwrap();
    assert_eq!(automatic.binding(), &bindings[1]);
    let pinned = WatchOptions::new(10).binding(bindings[0].id.clone());
    assert_eq!(
        session.watch_with(&id(), &[], pinned).unwrap_err(),
        Error::Unavailable(id(), Operation::Subscribe, bindings[0].status.clone())
    );
    let mut invalid = routes();
    invalid[0].source = verlet_core::Source::Memory;
    assert!(matches!(board(invalid), Err(Error::InvalidMetadata(_))));
    let mut invalid = routes();
    invalid[1].id = invalid[0].id.clone();
    assert!(matches!(board(invalid), Err(Error::InvalidMetadata(_))));
    for rate in [0, 1001] {
        let mut invalid = routes();
        invalid[0] = Binding::poll("slow".parse().unwrap(), rate, ClockSource::Target);
        assert!(matches!(board(invalid), Err(Error::InvalidMetadata(_))));
    }
}

#[test]
fn a_slow_reader_remembers_the_first_lost_timestamp_even_after_repeated_evictions() {
    let target = board(routes()).unwrap();
    let session = target.open().unwrap();
    let mut fast = session.watch(&id(), 500).unwrap();
    let mut slow = session.watch(&id(), 500).unwrap();
    let stream = target.stream(&fast).unwrap();
    stream.gap(7, 4, "missing").unwrap();
    fast.poll().unwrap();
    for n in 0..65 {
        stream.push(20 + n * n, state(n)).unwrap();
        assert_eq!(sample(&mut fast).sequence, n + 4);
    }
    assert_eq!(
        slow.poll(),
        Ok(Some(WatchEvent::Gap {
            sequence: 0,
            time_us: 7,
            count: 5,
            reason: GapReason::BufferOverrun,
        }))
    );
    stream.push(9999, state(65)).unwrap();
    assert_eq!(
        slow.poll(),
        Ok(Some(WatchEvent::Gap {
            sequence: 5,
            time_us: 21,
            count: 1,
            reason: GapReason::BufferOverrun,
        }))
    );
    assert_eq!(sample(&mut slow).time_us, 24);
    assert_eq!(target.next_due_us(), None);
}

#[test]
fn stream_only_routes_need_no_generator_and_cannot_reach_other_bindings_or_rates() {
    let mut target = MockTarget::new("bench".parse().unwrap());
    let input = Capability::new(
        id(),
        vec![],
        vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
    );
    target
        .add_capability(
            input,
            &[Operation::Subscribe],
            MockHandlers::default().subscriptions([
                Binding::stream("a".parse().unwrap(), 1000, ClockSource::Target),
                Binding::stream("b".parse().unwrap(), 1000, ClockSource::Target),
            ]),
        )
        .unwrap();
    let session = target.open().unwrap();
    let mut first = session.watch(&id(), 500).unwrap();
    let mut second = session
        .watch_with(
            &id(),
            &[],
            WatchOptions::new(500).binding("b".parse().unwrap()),
        )
        .unwrap();
    let mut third = session.watch(&id(), 501).unwrap();
    let stream = target.stream(&first).unwrap();
    stream.push(90, Value::U64(5)).unwrap();
    assert!(stream.push(89, Value::U64(6)).is_err());
    assert!(stream.gap(91, 0, "empty").is_err());
    assert_eq!(sample(&mut first).value, Value::U64(5));
    assert_eq!(first.poll(), Ok(None));
    assert_eq!(second.poll(), Ok(None));
    assert_eq!(third.poll(), Ok(None));
    drop(first);
    let mut replacement = session.watch(&id(), 500).unwrap();
    assert_eq!(stream.push(95, Value::U64(7)), Err(Error::StreamClosed));
    assert_eq!(replacement.poll(), Ok(None));
    let malformed = target.stream(&second).unwrap();
    let expected = Error::InvalidResult(id(), Operation::Subscribe);
    assert_eq!(malformed.push(95, Value::F32(0.0)), Err(expected.clone()));
    assert_eq!(second.poll(), Err(expected));
    assert_eq!(second.poll(), Ok(None));
    let active = target.stream(&third).unwrap();
    active.push(999, Value::U64(123)).unwrap();
    target.disconnect();
    assert_eq!(
        active.push(1000, Value::U64(234)),
        Err(Error::Source(SourceError::Disconnected))
    );
    assert_eq!(sample(&mut third).value, Value::U64(123));
    assert_eq!(third.poll(), Err(Error::Source(SourceError::Disconnected)));
    assert_eq!(
        replacement.poll(),
        Err(Error::Source(SourceError::Disconnected))
    );
}

#[test]
fn only_declared_streams_with_a_generator_can_be_scheduled() {
    let mut target = MockTarget::new("bench".parse().unwrap());
    let input = Capability::new(
        id(),
        vec![],
        vec![Signature::Subscribe(Descriptor::scalar(ScalarType::U64))],
    );
    let handlers = || {
        MockHandlers::default()
            .subscriptions(routes())
            .sample(|us| Ok(Value::U64(us)))
    };
    for bad in [
        handlers().scheduled_stream("unknown".parse().unwrap()),
        handlers().scheduled_stream("memory".parse().unwrap()),
        handlers()
            .scheduled_stream("telemetry".parse().unwrap())
            .scheduled_stream("telemetry".parse().unwrap()),
        MockHandlers::default()
            .subscriptions([routes()[1].clone()])
            .scheduled_stream("telemetry".parse().unwrap()),
    ] {
        assert!(matches!(
            target.add_capability(input.clone(), &[Operation::Subscribe], bad),
            Err(Error::InvalidMetadata(_))
        ));
        assert!(target.catalog().get(&id()).is_none());
    }

    target
        .add_capability(
            input,
            &[Operation::Subscribe],
            handlers()
                .subscriptions([
                    routes()[1].clone(),
                    Binding::stream("external".parse().unwrap(), 1000, ClockSource::Target),
                ])
                .scheduled_stream("telemetry".parse().unwrap()),
        )
        .unwrap();
    let session = target.open().unwrap();
    let mut generated = session.watch(&id(), 100).unwrap();
    let mut external = session
        .watch_with(
            &id(),
            &[],
            WatchOptions::new(100).binding("external".parse().unwrap()),
        )
        .unwrap();
    let producer = target.stream(&external).unwrap();
    target.sample_due();
    assert_eq!(sample(&mut generated).time_us, 0);
    assert_eq!(external.poll(), Ok(None));
    producer.push(123, Value::U64(5)).unwrap();
    assert_eq!(sample(&mut external).time_us, 123);
    assert_eq!(target.time_us(), Ok(0));
    drop(generated);
    assert_eq!(target.next_due_us(), None);
}
