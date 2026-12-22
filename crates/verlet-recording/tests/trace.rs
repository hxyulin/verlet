//! A task trace survives the file and rebuilds the same lanes.
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    num::NonZeroU64,
    sync::Arc,
};
use verlet_recording::{
    Capture, Error, Recording, Request, TraceRecord, TraceStats, TraceTask, TraceWriter,
    verlet_trace::{
        Event, Kind, TaskInfo,
        timeline::{Reducer, SpanKind},
    },
};

fn records() -> Vec<TraceRecord> {
    let event = |time_us, executor, kind| {
        TraceRecord::Event(Event {
            time_us,
            executor,
            kind,
        })
    };
    let label = |task, name: &str, deadline_us| {
        TraceRecord::Task(TraceTask {
            task,
            name: name.into(),
            period_us: Some(1000),
            deadline_us,
        })
    };
    vec![
        event(0, 1, Kind::PollStart),
        event(0, 1, Kind::Spawn(0x2000_0100)),
        label(0x2000_0100, "control", Some(200)),
        event(0, 1, Kind::Ready(0x2000_0100)),
        event(20, 1, Kind::PollBegin(0x2000_0100)),
        event(50, 2, Kind::Ready(u32::MAX)),
        event(80, 1, Kind::PollEnd(0x2000_0100)),
        event(80, 1, Kind::ExecutorIdle),
        event(900, 0, Kind::Lost(u32::MAX)),
        // A label with no hints and an empty name.
        label(u32::MAX, "", None),
        // The target's clock steps back. The file keeps the value.
        event(u64::MAX, 2, Kind::PollBegin(u32::MAX)),
        event(950, 2, Kind::End(u32::MAX)),
        event(960, 2, Kind::PollEnd(u32::MAX)),
    ]
}

/// Writes the records as two batches with distinct recorder timestamps.
fn write(path: &std::path::Path) -> TraceStats {
    let mut writer = TraceWriter::create(path, "bench").unwrap();
    for (n, record) in records().into_iter().enumerate() {
        match record {
            TraceRecord::Event(event) => writer.event(event).unwrap(),
            TraceRecord::Task(task) => writer.task(task.info()).unwrap(),
        }
        if n == 7 {
            writer.flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    }
    writer.finish().unwrap()
}

#[test]
fn a_disconnect_preserves_the_last_batch_and_reports_the_failure() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("partial.mcap");
    let mut writer = TraceWriter::create(&path, "bench").unwrap();
    let event = Event {
        time_us: 123,
        executor: 42,
        kind: Kind::PollStart,
    };
    writer.event(event).unwrap();
    let stats = writer
        .finish_with_failure("disconnected", "port closed")
        .unwrap();
    assert_eq!(stats.events, 1);
    let recording = Recording::open_trace(&path).unwrap();
    let trace = recording.trace().unwrap();
    assert_eq!(trace.records(), &[TraceRecord::Event(event)]);
    assert_eq!(trace.failure(), Some(("disconnected", "port closed")));

    let path = directory.path().join("no-diagnostic.mcap");
    let mut writer = TraceWriter::create(&path, "bench").unwrap();
    writer.event(event).unwrap();
    writer.finish_with_failure("", "").unwrap();
    let recording = Recording::open_trace(path).unwrap();
    let trace = recording.trace().unwrap();
    assert_eq!(trace.records(), &[TraceRecord::Event(event)]);
    assert_eq!(trace.failure().unwrap().0, "trace_interrupted");
}

#[test]
fn events_and_labels_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.mcap");
    let stats = write(&path);
    assert_eq!(
        stats,
        TraceStats {
            events: 11,
            tasks: 2,
            lost: u64::from(u32::MAX),
        }
    );
    // An existing file is never replaced.
    assert!(matches!(
        TraceWriter::create(&path, "bench"),
        Err(Error::Io(_))
    ));
    let long = "n".repeat(257);
    let mut other = TraceWriter::create(dir.path().join("other.mcap"), "bench").unwrap();
    let info = |name| TaskInfo {
        task: 1,
        name,
        period_us: None,
        deadline_us: None,
    };
    assert!(matches!(other.task(info(&long)), Err(Error::Invalid(_))));
    other.task(info(&long[1..])).unwrap();
    other.finish().unwrap();

    let recording = Recording::open_trace(&path).unwrap();
    assert!(recording.streams().is_empty() && recording.buses().is_empty());
    let trace = recording.trace().unwrap();
    assert_eq!(trace.target(), "bench");
    assert_eq!(trace.failure(), None);
    assert_eq!(trace.records(), records());
    assert_eq!(trace.seek(0), records());
    // Use the file's clock. Time spent creating the writer is not recorded.
    let (first, batch) = trace.batches_from(0).next().unwrap();
    assert_eq!(batch, &records()[..8]);
    assert_eq!(trace.seek(first), records());
    let between = first + 1;
    assert_eq!(trace.seek(between), &records()[8..]);
    assert!(trace.seek(u64::MAX).is_empty());
    let batches: Vec<_> = trace.batches_from(between).collect();
    assert_eq!(batches.len(), 1);
    assert!(batches[0].0 >= between);
    assert_eq!(batches[0].1, &records()[8..]);

    // The file rebuilds the lanes that the live events give.
    let mut reducer = Reducer::new();
    for record in records() {
        match record {
            TraceRecord::Event(event) => reducer.push(event),
            TraceRecord::Task(task) => reducer.info(task.info()),
        }
    }
    let timeline = trace.timeline();
    assert_eq!(timeline, reducer.finish());
    let control = &timeline.lanes[0];
    assert_eq!(control.name.as_deref(), Some("control"));
    assert_eq!(control.deadline_us, Some(200));
    let spans: Vec<_> = control
        .spans
        .iter()
        .map(|s| (s.kind, s.start_us, s.end_us, s.complete))
        .collect();
    assert_eq!(
        spans,
        [
            (SpanKind::Wait, 0, 20, true),
            (SpanKind::Poll, 20, 80, true)
        ]
    );
    assert_eq!(timeline.losses[0].count, u32::MAX);
    assert_eq!(timeline.lanes[1].name.as_deref(), Some(""));
}

#[test]
fn watch_streams_and_a_trace_share_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let watches = dir.path().join("watches.mcap");
    let mut target = verlet_core::demo::target().unwrap();
    let request = Request {
        id: "sim.speed".parse().unwrap(),
        selection: vec![],
        options: verlet_core::WatchOptions::new(100),
        origin_json: None,
    };
    let capture = Capture::subscribe(&target.open().unwrap(), [request]).unwrap();
    for _ in 0..2 {
        target.sample_due();
        target.advance_us(10_000).unwrap();
    }
    capture
        .write(&watches, NonZeroU64::new(2), || false)
        .unwrap();
    let trace_only = dir.path().join("trace.mcap");
    write(&trace_only);

    // Copy both files into one, on one increasing recorder clock. Each
    // file numbers its schemas and channels from one, so move the second.
    let both = dir.path().join("both.mcap");
    let mut writer = mcap::WriteOptions::new()
        .profile("verlet.v1")
        .create(BufWriter::new(File::create_new(&both).unwrap()))
        .unwrap();
    let mut time = 0;
    for (shift, path) in [(0, &watches), (100, &trace_only)] {
        for message in mcap::io::MessageReader::new(BufReader::new(File::open(path).unwrap())) {
            let mut message = message.unwrap();
            let channel = Arc::make_mut(&mut message.channel);
            channel.id += shift;
            if let Some(schema) = &mut channel.schema {
                Arc::make_mut(schema).id += shift;
            }
            time += 1_000;
            (message.log_time, message.publish_time) = (time, time);
            writer.write(&message).unwrap();
        }
    }
    writer.finish().unwrap();
    drop(writer);

    // A reader of watch streams keeps working and can ignore the trace.
    for recording in [
        Recording::open(&both).unwrap(),
        Recording::open_trace(&both).unwrap(),
    ] {
        assert_eq!(recording.streams().len(), 1);
        assert_eq!(recording.seek(0).len(), 2);
        assert_eq!(recording.trace().unwrap().records(), records());
    }
    // A file without a trace reads as before.
    let plain = Recording::open(&watches).unwrap();
    assert!(plain.trace().is_none());
    assert!(matches!(
        Recording::open_trace(&watches),
        Err(Error::Invalid("no task trace"))
    ));
    assert!(matches!(
        Recording::open(&trace_only),
        Err(Error::Invalid("no Verlet streams"))
    ));
}
