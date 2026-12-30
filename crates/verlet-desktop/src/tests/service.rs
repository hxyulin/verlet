use super::*;
use crate::{
    media::{Job, Playback},
    session::Remote,
};
use verlet_daemon::{Access, Attach, Client, Endpoint, RecordingState, Server, Stop};

pub(crate) fn with_service(test: impl FnOnce(Client, Client)) {
    with_probe_ram(Vec::new(), test);
}

pub(crate) fn with_probe_ram(words: Vec<(u64, u32)>, test: impl FnOnce(Client, Client)) {
    let endpoint = Endpoint::named(format!("desktop-{}", verlet_daemon::Uuid::new_v4()));
    let server = Server::new(Default::default());
    server.use_fake_probes_with_ram(words);
    let stop = Stop::default();
    let worker = {
        let endpoint = endpoint.clone();
        let stop = stop.clone();
        std::thread::spawn(move || server.run(&endpoint, &stop).unwrap())
    };
    let cli = verlet_daemon::connect_or_start(&endpoint, || Ok(())).unwrap();
    let desktop = verlet_daemon::connect(&endpoint).unwrap().unwrap();
    test(cli, desktop);
    stop.request();
    worker.join().unwrap();
}

#[cfg(unix)]
#[path = "../../../verlet-core/tests/support/board.rs"]
#[allow(dead_code)]
mod board;

#[cfg(unix)]
#[test]
fn joined_serial_tab_plots_samples_and_tasks_and_detects_a_pulled_cable() {
    use verlet_embassy::trace::{Kind, Label, Profiler};
    use verlet_firmware::runtime::Config;

    let profiler = Box::leak(Box::new(Profiler::<1, 16>::new()));
    let mut board = board::Board::with_config(Config {
        trace: Some(profiler),
        ..Config::DEFAULT
    });
    with_service(|cli, desktop| {
        let attached = cli
            .attach(
                Attach::Serial {
                    target: "bench".parse().unwrap(),
                    path: board.path.clone(),
                    baud: 921_600,
                },
                Access::User,
                true,
            )
            .unwrap();
        let session = verlet_client::wait(Remote::open(desktop, attached.id, false)).unwrap();
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(session).unwrap();
        let work = &mut desk.active().work;
        assert!(work.signals_at("loop.hidden").is_empty());
        let index = work.slot_by_path("loop.ticks").unwrap();
        desk.active().select(index);
        desk.watch(index, true);
        assert_eq!(desk.active().error, None);
        until(&mut desk, |w| w.rows[0].live.total >= 3);
        let peer = cli.open(attached.id).unwrap();
        use crate::actions::{Control, Entry};
        use verlet_core::Availability;
        let session = &desk.active().work.session;
        let actions = session.actions();
        assert!(crate::tasks::available(session, &actions));
        // No trace reply yet. Only a Start can ask the firmware.
        assert_eq!(actions.readiness(Entry::Tasks), Availability::Unknown);
        assert!(actions.has(Entry::Link) && !actions.has(Entry::Console));
        desk.toggle_tasks();
        assert_eq!(desk.active().trace_control(&actions), Control::Start);
        desk.start_tasks();
        profiler.label(
            7,
            &Label {
                name: "control",
                period_us: Some(1000),
                deadline_us: Some(100),
            },
        );
        for (time, kind) in [
            (1, Kind::Spawn(7)),
            (10, Kind::Ready(7)),
            (20, Kind::PollBegin(7)),
            (140, Kind::PollEnd(7)),
        ] {
            profiler.record(Some(time), 1, kind);
        }
        let start = Instant::now();
        loop {
            desk.sync_tasks();
            let trace = desk.active().tasks.as_ref().unwrap();
            assert_eq!(trace.error, None);
            if let Some(lanes) = trace.panel.lanes()
                && lanes.rows.iter().any(|row| row.stats.poll_us == 120)
            {
                assert_eq!(lanes.rows[0].label(), "control");
                assert_eq!(lanes.rows[0].stats.deadline_misses, 1);
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "task trace timeout"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(peer.trace().err().unwrap().code(), "busy");
        let samples = desk.active().work.rows[0].live.total;
        until(&mut desk, |w| w.rows[0].live.total > samples);
        // The owner reports the slot as held to every client. This tab
        // holds it, so it keeps Stop.
        let trace = |desk: &mut Desk, done: &dyn Fn(Availability, bool) -> bool| {
            let start = Instant::now();
            loop {
                desk.sync_tasks();
                let tab = desk.active();
                let actions = tab.work.session.actions();
                let running = tab.tasks.as_ref().unwrap().running();
                if done(actions.readiness(Entry::Tasks), running) {
                    return tab.trace_control(&actions);
                }
                assert!(start.elapsed() < Duration::from_secs(3), "status timeout");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let held = trace(&mut desk, &|ready, _| {
            matches!(ready, Availability::Blocked(_))
        });
        assert_eq!(held, Control::Stop);
        // The release frees the slot. The trace replied, so the profiler is known.
        desk.stop_tasks();
        let released = trace(&mut desk, &|ready, running| {
            !running && ready == Availability::Available
        });
        assert_eq!(released, Control::Start);
        assert_eq!(desk.active().tasks.as_ref().unwrap().error, None);
        peer.trace().unwrap();
        let status = peer.status().unwrap().link.unwrap();
        assert_eq!(status.info.boot_id, board::BOOT_ID);
        assert!(matches!(
            peer.read(&"loop.ticks".parse().unwrap())
                .unwrap()
                .reading()
                .value,
            Value::U32(_)
        ));
        board.unplug();
        until(&mut desk, |w| w.session.closed());
        desk.refresh();
        assert!(!desk.active().connected);
    });
}

fn joined(cli: &Client, desktop: Client) -> (Desk, verlet_daemon::Session) {
    let attached = cli.attach(Attach::Tuning, Access::User, true).unwrap();
    let session = verlet_client::wait(Remote::open(desktop, attached.id, false)).unwrap();
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.accept_service(session).unwrap();
    let index = desk
        .active()
        .work
        .slot_by_path("motor.state.speed")
        .unwrap();
    desk.active().select(index);
    desk.watch(index, true);
    assert_eq!(desk.active().error, None);
    until(&mut desk, |w| w.rows[0].live.total >= 3);
    (desk, cli.open(attached.id).unwrap())
}

#[test]
fn joined_tab_records_competing_edits_and_leaves_the_owner_running() {
    with_service(|cli, desktop| {
        let (mut desk, peer) = joined(&cli, desktop);
        assert!(desk.runtime.client().sessions().unwrap().is_empty());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.mcap");
        let mut job = Job::start(desk.active(), path.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !peer
            .recordings()
            .unwrap()
            .iter()
            .any(|j| j.stats.samples >= 2)
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let s = &desk.active().work.session;
        let id = "motor.config".parse().unwrap();
        let gains = |kp| {
            Value::Record(
                [
                    ("kp".into(), Value::F32(kp)),
                    ("ki".into(), Value::F32(10.)),
                ]
                .into(),
            )
        };
        let apply = |kp| {
            let snapshot = verlet_client::wait(s.read_parameter(&id)).unwrap();
            let base = parameters::Baseline {
                value: snapshot.value().clone(),
                checked: Some(snapshot),
            };
            if kp == 1.0 {
                peer.write(&id, gains(0.75)).unwrap();
            }
            verlet_client::wait(s.replace(&id, &base, gains(kp), |_| true)).unwrap()
        };
        assert_eq!(
            apply(1.),
            verlet_daemon::CheckedWrite::Conflict(gains(0.75))
        );
        assert_eq!(
            apply(1.8),
            verlet_daemon::CheckedWrite::Applied {
                readback: Ok(gains(1.8))
            }
        );
        job.stop();
        assert!(job.join().unwrap().samples >= 2);
        assert_eq!(
            peer.recordings().unwrap()[0].state,
            RecordingState::Complete
        );
        let replay = Playback::open(&path).unwrap();
        assert_eq!(replay.recording.changes().len(), 2);
        assert_eq!(replay.tracks.len(), 1);
        desk.close();
        assert_eq!(peer.read(&id).unwrap().reading().value, gains(1.8));
        cli.detach(peer.id()).unwrap();
    });
}

#[test]
fn owner_detach_marks_the_joined_tab_disconnected_even_without_watches() {
    with_service(|cli, desktop| {
        let (mut desk, peer) = joined(&cli, desktop);
        desk.active().work.rows.clear();
        cli.detach(peer.id()).unwrap();
        until(&mut desk, |w| w.session.closed());
        desk.refresh();
        assert!(!desk.active().connected);
    });
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_service_parameter_editor_checks_the_value_seen_by_another_connection() {
    with_service(|cli, desktop| {
        let (desk, peer) = joined(&cli, desktop);
        let mut ui = rendered(desk, [1180., 780.]);
        ui.update(|d, cx| {
            d.active()
                .show(&NodeRef::capability("motor.config".parse().unwrap()));
            cx.notify();
        });
        ui.click(Find::key("param-edit"));
        finish(&mut ui);
        ui.settle();
        ui.click(Find::key("param-0-0"));
        ui.replace_text(0..ui.find(Find::key("param-0-0")).text.len(), "1.8");
        let mut journal = peer.write_journal().unwrap();
        ui.click(Find::key("param-apply"));
        finish(&mut ui);
        assert!(journal.poll().unwrap().is_some());
        assert!(journal.poll().unwrap().is_none());
        let Value::Record(values) = peer
            .read(&"motor.config".parse().unwrap())
            .unwrap()
            .reading()
            .value
        else {
            panic!()
        };
        assert_eq!(values["kp"], Value::F32(1.8));
        ui.click(Find::key("board-menu"));
        ui.click(Find::key("disconnect"));
        assert!(cli.open(peer.id()).is_ok());
    });
}

#[test]
fn autosave_restores_watches_only_on_the_exact_joined_session() {
    with_service(|cli, desktop| {
        let (mut desk, original) = joined(&cli, desktop);
        desk.remember_layout();
        let layout = desk.prefs.layouts.first().unwrap().clone();
        let tab = layout
            .rejoin(desk.tabs[0].work.session.clone(), &desk)
            .unwrap();
        assert_eq!(tab.work.rows.len(), 1);
        assert_eq!(tab.work.charts.list().len(), 1);
        assert_eq!(
            tab.work.session.remote().unwrap().handle.id(),
            original.id()
        );
        // A page has no list of recent files. It keeps a named layout for its
        // session, and joins it without the document if that is out of reach.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench.verlet.toml");
        let loaded = crate::workspace::saved(&desk.tabs[0].work, &path);
        desk.tabs[0].work.charts.document.loaded = Some(loaded);
        desk.prefs.layouts.clear();
        desk.remember_layout();
        assert!(desk.prefs.recent.is_empty());
        let named = desk.prefs.layouts.first().unwrap().clone();
        assert_eq!(named.path.as_ref(), Some(&path));
        std::fs::remove_file(&path).unwrap();
        let session = desk.tabs[0].work.session.clone();
        assert!(named.rejoin(session.clone(), &desk).is_err());
        let tab = named.untitled().rejoin(session, &desk).unwrap();
        assert_eq!(tab.work.rows.len(), 1);
        // A new owner can advertise the very same target and catalog.
        cli.detach(original.id()).unwrap();
        let other_id = cli.attach(Attach::Tuning, Access::User, true).unwrap().id;
        let other = verlet_client::wait(Remote::open(cli, other_id, false)).unwrap();
        assert!(layout.rejoin(other, &desk).is_err());
    });
}

#[test]
fn a_viewer_watches_but_changes_nothing_and_continues_after_a_lost_link() {
    use crate::session::Role;
    with_service(|cli, desktop| {
        let id = cli.attach(Attach::Tuning, Access::User, true).unwrap().id;
        let view = |client: Client| {
            let handle = client.open(id).unwrap();
            verlet_client::wait(Remote::join(client, handle, Role::Viewer)).unwrap()
        };
        let mut desk =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        desk.accept_service(view(desktop)).unwrap();
        let index = desk
            .active()
            .work
            .slot_by_path("motor.state.speed")
            .unwrap();
        desk.active().select(index);
        desk.watch(index, true);
        until(&mut desk, |w| w.rows[0].live.total >= 3);

        let session = desk.active().work.session.clone();
        assert!(session.viewer());
        let actions = session.actions();
        assert!(!actions.has(crate::actions::Entry::Console));
        let config = "motor.config".parse().unwrap();
        let value = verlet_client::wait(session.read_parameter(&config)).unwrap();
        assert!(matches!(
            value,
            crate::session::ParameterSnapshot::Seen(Value::Record(_))
        ));

        verlet_client::wait(session.remote().unwrap().leave()).unwrap();
        until(&mut desk, |w| w.session.closed());
        desk.refresh();
        desk.resume_viewer(view(cli.clone())).unwrap();
        assert_eq!(desk.tabs.len(), 1);
        assert!(desk.tabs[0].connected);
        assert_eq!(desk.tabs[0].work.charts.list().len(), 1);
        until(&mut desk, |w| w.rows[0].live.total >= 3);

        // A page that loads again starts from its saved layout.
        desk.remember_layout();
        let mut page =
            Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
        page.prefs.layouts = desk.prefs.layouts.clone();
        page.resume_viewer(view(cli)).unwrap();
        assert_eq!(page.tabs[0].work.charts.list().len(), 1);
    });
}

#[test]
fn a_view_shows_the_recording_that_an_earlier_view_started() {
    with_service(|cli, desktop| {
        let (mut desk, peer) = joined(&cli, desktop);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.mcap");
        let speed = verlet_recording::Request {
            id: "motor.state".parse().unwrap(),
            selection: vec![verlet_core::Selector::Field("speed".into())],
            options: verlet_core::WatchOptions::new(50),
            origin_json: None,
        };
        let running = peer.start_recording(&path, [speed], None).unwrap();
        let remote = match desk.active().work.session.clone() {
            crate::Session::Service(remote) => remote,
            crate::Session::Local(_) => unreachable!(),
        };
        let mut job = Job::adopt(desk.active(), remote, running).unwrap();
        assert!(job.adopted());
        assert_eq!(
            job.changes(&desk.active().work),
            crate::media::Changes::default()
        );
        job.wait_for_samples(2);
        job.stop();
        assert!(job.join().unwrap().samples >= 2);
        assert!(Playback::open(&path).is_ok());
    });
}
