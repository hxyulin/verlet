//! Manually delivered target timestamps. Only the reader pump runs on a timer.
use super::*;
use crate::{
    charts::{Charts, Definition, Frame, Inputs, Sampling, SignalId},
    history::History,
    workspace::Active,
};
use verlet_core::{
    Binding, Capability, Descriptor, MockHandlers, MockStream, MockTarget, Operation, ScalarType,
    Signature, Unit,
};
use verlet_desktop::derived::{AlignedSeries, Alignment, Break, End, Miss, Number};
use verlet_recording::{Capture, Request};

fn install(charts: &mut Charts, inputs: &Inputs) -> SignalId {
    let id = charts.next_formula();
    let plan = charts
        .propose(
            inputs,
            Definition {
                id,
                key: "error".into(),
                expression: "command - measured".into(),
                sampling: Some(Sampling {
                    driver: "measured".into(),
                    align: vec![("command".into(), Alignment::Previous { max_age_us: 15_000 })],
                }),
            },
        )
        .unwrap();
    charts.apply_formula(plan, "error", None).unwrap();
    id
}

fn settle(
    charts: &Charts,
    id: SignalId,
    mut frame: impl FnMut(usize) -> Frame,
) -> Arc<AlignedSeries> {
    let start = Instant::now();
    while charts.prepare(&mut frame) {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::yield_now();
    }
    assert_eq!(charts.calculation_error(), None);
    let History::Derived(series) = charts.calculated(id).unwrap() else {
        panic!()
    };
    Arc::new(series.series.clone())
}

fn refresh(w: &mut Workspace, ready: impl Fn(&Workspace) -> bool) {
    let start = Instant::now();
    loop {
        for row in &mut w.rows {
            row.refresh();
        }
        if ready(w) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn target() -> MockTarget {
    let mut target = MockTarget::new("controller".parse().unwrap());
    for name in ["measured", "command"] {
        let desc = Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count);
        let route = Binding::stream("telemetry".parse().unwrap(), 100, ClockSource::Target);
        target
            .add_capability(
                Capability::new(
                    name.parse().unwrap(),
                    vec![],
                    vec![Signature::Subscribe(desc)],
                ),
                &[Operation::Subscribe],
                MockHandlers::default()
                    .sample(|_| Ok(Value::U64(0)))
                    .subscriptions([
                        route,
                        Binding::poll("memory".parse().unwrap(), 100, ClockSource::Host),
                    ]),
            )
            .unwrap();
    }
    target
}

fn stream(runtime: &Runtime, w: &Workspace, name: &str) -> MockStream {
    let reader = w
        .session
        .local()
        .watch(&name.parse().unwrap(), 100)
        .unwrap();
    runtime
        .mock_stream(w.session.local().id().unwrap(), &reader)
        .unwrap()
}

fn live_workspace() -> (Runtime, Pump, Workspace) {
    let runtime = Runtime::new();
    let sid = runtime.attach_mock(target()).unwrap();
    let pump = Pump::new(|| true).unwrap();
    let mut w = Workspace::empty(runtime.client().open(sid).unwrap()).unwrap();
    for name in ["measured", "command"] {
        let raw = w.nodes.iter().position(|node| node.path == name).unwrap();
        w.watch(raw, WatchOptions::new(100), false, &pump).unwrap();
    }
    (runtime, pump, w)
}

#[test]
fn delayed_secondary_freeze_stop_restart_and_backward_mcap_seek() {
    let (runtime, pump, mut w) = live_workspace();
    let inputs = Active::Live(&w).inputs();
    let command_id = inputs["command"].id.raw().unwrap();
    let id = install(&mut w.charts, &inputs);
    let capture = Capture::subscribe(
        w.session.local(),
        ["measured", "command"].map(|name| Request {
            id: name.parse().unwrap(),
            selection: vec![],
            options: WatchOptions::new(100),
            origin_json: None,
        }),
    )
    .unwrap();
    let measured = stream(&runtime, &w, "measured");
    let command = stream(&runtime, &w, "command");
    for i in 0..6 {
        measured.push(i * 10_000, Value::U64(i)).unwrap();
    }
    command.push(0, Value::U64(10)).unwrap();
    command.push(10_000, Value::U64(13)).unwrap();
    refresh(&mut w, |w| {
        w.rows[0].live.total == 6 && w.rows[1].live.total == 2
    });
    let live = |w: &Workspace| settle(&w.charts, id, |i| w.calculation(i));
    let early = live(&w);
    assert_eq!((early.observations.len(), early.pending), (1, 5));
    assert_eq!(
        w.charts.calculated(id).unwrap().waiting().unwrap(),
        "Waiting for command · through 0 µs"
    );

    // The pump has advanced past the batch the user actually saw.
    command.gap(15_000, 3, "lost").unwrap();
    command.push(20_000, Value::U64(23)).unwrap();
    command.push(30_000, Value::U64(32)).unwrap();
    command.push(40_000, Value::U64(43)).unwrap();
    refresh(&mut w, |w| w.rows[1].live.total == 6);
    w.freeze();
    assert_eq!(w.rows[1].visible().total, 2);
    let frozen = live(&w);
    assert_eq!(frozen.pending, 0);
    assert!(
        matches!(&frozen.observations[1].value, Err(Break::Alignment {reason,..}) if **reason == Miss::Incomplete)
    );
    w.follow();
    let resumed = live(&w);
    assert_eq!(resumed.pending, 2);
    assert_eq!(resumed.observations[2].value, Ok(Number::Integer(21)));
    assert!(resumed.break_before[2]);
    let history = w.charts.calculated(id).unwrap();
    assert!(measure::Stats::calculate(&history, [0, 30_000]).partial);
    assert!(matches!(
        analysis::analyze(history.events(), 0, &Default::default()).spectrum,
        Err("A formula input was interrupted.")
    ));

    let data = w.rows[1].live.events.clone();
    w.rows[1].stop();
    assert!(Arc::ptr_eq(&data, &w.rows[1].live.events));
    let stopped = live(&w);
    assert_eq!(stopped.pending, 0);
    assert_eq!(stopped.observations[4].value, Ok(Number::Integer(39)));
    assert!(
        matches!(&stopped.observations[5].value, Err(Break::Alignment {reason,..}) if **reason == Miss::Ended(End::Stopped))
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tracking.mcap");
    let deadline = Instant::now() + Duration::from_secs(3);
    let stats = capture
        .write(&path, std::num::NonZeroU64::new(6), || {
            Instant::now() >= deadline
        })
        .unwrap();
    assert_eq!((stats.samples, stats.missing), (11, 3));

    let generation = w.rows[1].live.generation.clone();
    w.watch(command_id, WatchOptions::new(100), false, &pump)
        .unwrap();
    assert!(!Arc::ptr_eq(&generation, &w.rows[1].live.generation));
    assert!(w.charts.calculated(id).is_none());
    assert_eq!(live(&w).pending, 6);
    let replacement = stream(&runtime, &w, "command");
    replacement.push(40_000, Value::U64(77)).unwrap();
    replacement.fail("link down").unwrap();
    refresh(&mut w, |w| !w.rows[1].running());
    let failed = live(&w);
    assert_eq!(failed.observations[4].value, Ok(Number::Integer(73)));
    assert!(
        matches!(&failed.observations[5].value, Err(Break::Alignment {reason,..}) if matches!(&**reason, Miss::Ended(End::Failed(e)) if e.contains("link down")))
    );

    compare_replay(&path, &stopped);
}

fn compare_replay(path: &std::path::Path, stopped: &AlignedSeries) {
    let mut p = media::Playback::open(path).unwrap();
    assert_eq!(p.run, p.another_view().unwrap().run);
    assert_ne!(p.run, media::Playback::open(path).unwrap().run);
    let inputs = Active::Replay(&p).inputs();
    let replay = install(&mut p.charts, &inputs);
    p.span = 20_000;
    let end = p.end;
    let Frame::Replay(slice) = p.calculation(inputs["command"].id.raw().unwrap(), 0) else {
        panic!()
    };
    let (data, _) = slice.read();
    assert_eq!(data.latest(), Some(30_000));
    assert_eq!(data.end, End::Next(40_000));
    p.seek(end);
    assert!(p.charts.prepare(|i| p.calculation(i, end)));
    for pos in [0, end, 0] {
        p.seek(pos);
        assert!(p.charts.calculated(replay).is_none());
        let result = settle(&p.charts, replay, |i| p.calculation(i, pos));
        assert_eq!(result.pending, 0);
        let first = result.observations[0].time_us as usize / 10_000;
        assert_eq!(first, if pos == 0 { 0 } else { 2 });
        for (i, observation) in result.observations.iter().enumerate() {
            if observation.time_us == 50_000 {
                assert!(
                    matches!(&observation.value, Err(Break::Alignment {reason,..}) if **reason == Miss::Ended(End::Drained))
                );
            } else {
                assert_eq!(observation, &stopped.observations[first + i]);
                assert_eq!(result.break_before[i], stopped.break_before[first + i]);
            }
        }
    }
}

#[test]
fn pending_eviction_is_local_and_hidden_dependencies_survive_only_while_bound() {
    let (runtime, pump, mut w) = live_workspace();
    let inputs = Active::Live(&w).inputs();
    let command = inputs["command"].id;
    let measured = stream(&runtime, &w, "measured");
    let mixed = install(&mut w.charts, &inputs);
    let mut add = |key: &str, expr: &str| {
        let id = w.charts.next_formula();
        let plan = w
            .charts
            .propose(
                &inputs,
                Definition {
                    id,
                    key: key.into(),
                    expression: expr.into(),
                    sampling: None,
                },
            )
            .unwrap();
        w.charts.apply_formula(plan, key, None).unwrap();
        id
    };
    let indirect = add("magnitude", "abs(error)");
    let independent = add("negative", "-measured");
    let first = w.charts.list()[0].id;
    w.charts.edit(charts::Edit::Toggle(first, mixed)).unwrap();
    assert!(!w.charts.visible(mixed));
    assert!(w.charts.depends_on(indirect, command));
    assert!(w.charts.uses(mixed).contains(&"magnitude".to_owned()));
    assert_eq!(w.charts.dependencies().count(), 2);

    measured.push(0, Value::U64(99)).unwrap();
    measured.push(1, Value::U64(100)).unwrap();
    refresh(&mut w, |w| w.rows[0].live.total == 2);
    let mut reads = std::collections::HashSet::new();
    assert!(w.charts.prepare(|raw| {
        assert!(reads.insert(raw), "read a shared snapshot twice");
        w.calculation(raw)
    }));
    assert_eq!(reads.len(), 2);
    assert_eq!(settle(&w.charts, indirect, |i| w.calculation(i)).pending, 2);
    let negative = settle(&w.charts, independent, |i| w.calculation(i));
    assert_eq!(negative.observations[1].value, Ok(Number::Integer(-100)));

    measured
        .push(reader::WINDOW_US + 2, Value::U64(101))
        .unwrap();
    refresh(&mut w, |w| w.rows[0].live.total == 3);
    assert_eq!(w.rows[0].live.before_us, Some(1));
    assert_eq!(settle(&w.charts, indirect, |i| w.calculation(i)).pending, 1);
    assert_eq!(w.charts.incomplete(indirect), 2);
    assert_eq!(w.charts.incomplete(independent), 0);

    // A rejected clock edit keeps the working reader and graph.
    let old = w.rows[1].live.clone();
    let host = WatchOptions::new(100).binding("memory".parse().unwrap());
    assert!(
        w.watch(command.raw().unwrap(), host, false, &pump)
            .unwrap_err()
            .contains("same run and clock")
    );
    assert!(w.rows[1].live == old);
    assert!(w.charts.calculated(indirect).is_some());
    let last = w.charts.list().last().unwrap().id;
    w.charts.edit(charts::Edit::Duplicate(last)).unwrap();
    w.remove(command.raw().unwrap());
    assert_eq!(w.charts.list().len(), 2);
    w.charts.undo();
    assert_eq!(w.charts.list().len(), 1);
    assert_eq!(w.charts.derived_ids().collect::<Vec<_>>(), [independent]);
    assert_eq!(
        settle(&w.charts, independent, |i| w.calculation(i)).observations[0].value,
        Ok(Number::Integer(-101))
    );
}
