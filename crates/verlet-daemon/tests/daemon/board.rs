//! Board tools through a daemon, on simulated boards only.
use super::*;
use verlet_core::diagnostic::{Diagnostic, DiagnosticKind, ImageMatch, Stop};
use verlet_core::probe::board::{
    Action, AfterFlash, Board, Confirmed, FlashPhase, FlashPlan, MockBoard,
};
use verlet_core::probe::inspection::{DebugImage, Halt, RegisterWidth};
use verlet_daemon::RecordingState;
use verlet_recording::{DiagnosticRecord, Recording};

const PROFILE: &str = include_str!("../../../../docs/examples/mock/h723.toml");

fn profile() -> Attach {
    Attach::MockProfile(PROFILE.into())
}

fn yes() -> Confirmed {
    Confirmed::by_user()
}

fn plan() -> FlashPlan {
    let board = Board::new(MockBoard::CHIP).unwrap();
    board.plan(MockBoard::ELF).unwrap()
}

/// The captures of a finished recording. Deletes the file.
fn captures(file: &std::path::Path) -> Vec<Diagnostic> {
    let recording = Recording::open(file).unwrap();
    std::fs::remove_file(file).unwrap();
    let kinds = recording.diagnostics().iter().map(|d| d.kind.clone());
    kinds
        .map(|kind| match kind {
            DiagnosticRecord::Capture(d) => *d,
            missed => panic!("expected a capture, got {missed:?}"),
        })
        .collect()
}

#[test]
fn a_client_inspects_a_shared_board_while_others_watch_and_record() {
    let host = Host::new(Limits::default());
    let owner = host.client();
    let id = owner.attach(profile(), Access::User, true).unwrap().id;
    let session = owner.open(id).unwrap();
    let speed = "motor.speed".parse().unwrap();
    let mut watch = session
        .watch_with(&speed, &[], WatchOptions::new(100))
        .unwrap();
    let file = recording_path();
    let job = session
        .start_recording(&file, [record_stream("motor.speed")], None)
        .unwrap();

    let board = host.client().open(id).unwrap().board().unwrap().unwrap();
    assert!(board.simulated() && !board.ended().unwrap());
    assert_eq!(board.chip(), MockBoard::CHIP);
    let image = DebugImage::from_bytes(MockBoard::ELF).unwrap();
    let faults = board.faults().unwrap();
    assert_eq!(code(board.capture(Halt::Never, 64)), "halt_required");
    let traced = board.backtrace(&image, Halt::Allow, 4096).unwrap();
    let DiagnosticKind::Core(core) = &traced.kind else {
        panic!("{traced:?}")
    };
    assert!(matches!(core.stop, Stop::Halted(_)));
    let trace = core.trace.as_ref().unwrap();
    assert!(matches!(trace.image, ImageMatch::Sampled(n) if n > 0));
    assert!(trace.backtrace.end.is_complete());
    let plain = board.capture(Halt::Allow, 4).unwrap();

    assert_eq!(
        board
            .read_register(0x4001_1000, RegisterWidth::Word)
            .unwrap(),
        0xd
    );
    assert_eq!(board.verify(&plan()).unwrap(), plan().image_bytes());
    assert_eq!(code(board.read_memory(0x0800_0000, 0)), "too_long");
    assert_eq!(code(board.read_memory(0x1000_0000, 4)), "outside_memory");

    // A restart would leave one recording with two boots.
    for action in [Action::Reset, Action::ResetAndHalt] {
        assert_eq!(code(board.control(action, yes())), "recording_active");
    }
    let flash = board.flash(&plan(), AfterFlash::Run, yes(), |_| {});
    assert_eq!(code(flash), "recording_active");
    assert!(!board.control(Action::Run, yes()).unwrap().core.halted);
    let done = session.stop_recording(job.id).unwrap();
    assert_eq!(done.state, RecordingState::Complete);
    // Every report once, in order, exactly as the client saw it.
    assert_eq!(captures(&file), [faults, traced, plain]);

    let halted = board.control(Action::ResetAndHalt, yes()).unwrap();
    assert!(halted.core.halted && !halted.session_ended);
    let running = board.control(Action::Reset, yes()).unwrap();
    assert!(!running.core.halted && !running.session_ended);
    let (last, _) = sample(&mut watch);
    assert!(sample(&mut watch).0 > last);
}

#[test]
fn a_simulated_board_flashes_in_place_and_keeps_its_session() {
    let host = Host::new(Limits::default());
    host.server.use_fake_probes();
    let client = host.client();
    let probe = swd("1209:4853:daemon-board", MockBoard::CHIP);
    for target in [profile(), probe] {
        let id = client.attach(target, Access::Private, false).unwrap().id;
        let board = client.open(id).unwrap().board().unwrap().unwrap();
        assert!(board.simulated());
        // The daemon plans as the driver would in this process.
        assert_eq!(board.plan(MockBoard::ELF).unwrap(), plan());
        assert_eq!(code(board.plan(b"not an ELF")), "invalid_image");
        let mut data = plan().data().to_vec();
        let byte = data[0].1.last_mut().unwrap();
        *byte = !*byte;
        let other = Board::new(MockBoard::CHIP).unwrap();
        let other = other.plan_segments(data).unwrap();
        assert_eq!(code(board.verify(&other)), "verify_mismatch");
        let mut phases = Vec::new();
        let change = board
            .flash(&other, AfterFlash::Halt, yes(), |p| {
                assert!(p.done <= p.total);
                phases.push(p.phase);
            })
            .unwrap();
        phases.dedup();
        assert_eq!(
            phases,
            [FlashPhase::Erase, FlashPhase::Program, FlashPhase::Verify]
        );
        assert!(change.core.halted && !change.session_ended);
        assert_eq!(board.verify(&other).unwrap(), other.image_bytes());
        let image = DebugImage::from_bytes(MockBoard::ELF).unwrap();
        // The wrong image is refused before the core is even considered.
        assert_eq!(
            code(board.backtrace(&image, Halt::Never, 64)),
            "artifact_mismatch"
        );
        assert!(!board.ends_session(Action::Reset).unwrap());
        assert_eq!(client.sessions().unwrap().len(), 1);
        client.detach(id).unwrap();
        assert!(board.ended().unwrap());
        assert_eq!(code(board.faults()), "disconnected");
        assert_eq!(code(board.control(Action::Run, yes())), "disconnected");
    }
}

#[test]
fn only_a_client_that_can_detach_a_session_can_change_its_board() {
    let host = Host::new(Limits::default());
    let owner = host.client();
    let attached = owner.attach(profile(), Access::User, false).unwrap();
    let id = attached.id;
    let guest = host.client().open(id).unwrap().board().unwrap().unwrap();
    guest.faults().unwrap();
    for action in [Action::Reset, Action::ResetAndHalt, Action::Run] {
        assert_eq!(code(guest.control(action, yes())), "permission_denied");
    }
    let flash = guest.flash(&plan(), AfterFlash::Run, yes(), |_| {});
    assert_eq!(code(flash), "permission_denied");
    let board = owner.open(id).unwrap().board().unwrap().unwrap();
    board.control(Action::Reset, yes()).unwrap();

    // The token carries the right to a second connection, and to no third.
    let trusted = host.client();
    let session = trusted.open_with(id, attached.token).unwrap();
    let board = session.board().unwrap().unwrap();
    board.control(Action::Reset, yes()).unwrap();
    board
        .flash(&plan(), AfterFlash::Run, yes(), |_| {})
        .unwrap();
    assert_eq!(
        code(guest.control(Action::Reset, yes())),
        "permission_denied"
    );
    assert_eq!(code(host.client().detach(id)), "permission_denied");
    trusted.detach(id).unwrap();
    assert_eq!(code(owner.open(id)), "unknown_session");

    let demo = owner.attach(Attach::Demo, Access::Private, false).unwrap();
    assert!(owner.open(demo.id).unwrap().board().unwrap().is_none());
}

#[test]
fn the_wire_needs_consent_and_a_lost_client_still_leaves_its_capture() {
    use pb::{reply::Body as R, request::Body as Q};
    let host = Host::new(Limits::default());
    let client = host.client();
    let id = client.attach(profile(), Access::User, true).unwrap().id;
    let session = client.open(id).unwrap();
    let file = recording_path();
    let job = session
        .start_recording(&file, [record_stream("motor.speed")], None)
        .unwrap();
    let mut stream = host.pipe(64 * 1024);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        greet(&mut stream, PROTOCOL).await;
        let open = Q::Open(pb::Open {
            session: Some(pb::SessionRef {
                instance: id.instance.to_string(),
                number: id.number,
            }),
            token: Vec::new(),
        });
        let R::Opened(pb::Opened { handle, .. }) = ask(&mut stream, 1, open).await else {
            panic!("expected a handle")
        };
        let mut refused = async |id, body| match ask(&mut stream, id, body).await {
            R::Error(e) => e.code,
            other => panic!("expected a refusal, got {other:?}"),
        };
        for (i, action) in ["reset", "reset_halt", "run"].into_iter().enumerate() {
            let control = pb::ControlBoard {
                handle,
                action: action.into(),
                confirmed: false,
            };
            let code = refused(2 + i as u64, Q::ControlBoard(control)).await;
            assert_eq!(code, "confirmation_required");
        }
        let flash = pb::FlashBoard {
            handle,
            ..Default::default()
        };
        assert_eq!(
            refused(5, Q::FlashBoard(flash.clone())).await,
            "confirmation_required"
        );
        let staged = plan();
        let (address, data) = staged.data()[0].clone();
        let stage = pb::StageImage {
            handle,
            image: None,
            address,
            data,
        };
        let R::Resource(image) = ask(&mut stream, 6, Q::StageImage(stage)).await else {
            panic!("expected an image")
        };
        // The user never saw the sectors that this image needs.
        let flash = pb::FlashBoard {
            image: image.id,
            confirmed: true,
            ..flash
        };
        let R::Error(error) = ask(&mut stream, 7, Q::FlashBoard(flash)).await else {
            panic!("expected a refusal")
        };
        assert_eq!(error.code, "invalid_image");

        let capture = pb::CaptureCore {
            handle,
            halt: true,
            stack_bytes: 64,
            hold: true,
        };
        let R::CoreCapture(held) = ask(&mut stream, 8, Q::CaptureCore(capture)).await else {
            panic!("expected a capture")
        };
        assert!(held.resource.is_some() && !held.stacks.is_empty());
    });
    drop(stream);
    // The daemon notices the closed pipe on its own thread.
    thread::sleep(Duration::from_millis(200));
    session.stop_recording(job.id).unwrap();
    let records = captures(&file);
    assert_eq!(records.len(), 1);
    assert!(matches!(&records[0].kind, DiagnosticKind::Core(c) if c.trace.is_none()));
}

#[test]
fn a_flash_for_one_board_reaches_no_other() {
    use pb::{reply::Body as R, request::Body as Q};
    let host = Host::new(Limits::default());
    let client = host.client();
    let id = client.attach(profile(), Access::User, true).unwrap().id;
    let session = client.open(id).unwrap();
    let board = session.board().unwrap().unwrap();
    let mut data = plan().data().to_vec();
    let byte = data[0].1.last_mut().unwrap();
    *byte = !*byte;
    let other = Board::new(MockBoard::CHIP).unwrap();
    let other = other.plan_segments(data).unwrap();
    let flash = |id| {
        let plan = other.clone().for_board(id);
        board.flash(&plan, AfterFlash::Run, yes(), &mut |_| {})
    };
    let found = board.identify().unwrap();
    assert_eq!(
        code(flash("000000010000000200000003".parse().unwrap())),
        "wrong_board"
    );
    assert!(!board.ended().unwrap());
    board.verify(&plan()).unwrap();
    flash(found).unwrap();
    board.verify(&other).unwrap();

    // The request for one board is invalid without it.
    let mut stream = host.pipe(64 * 1024);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        greet(&mut stream, PROTOCOL).await;
        let flash = Q::FlashIdentified(pb::FlashBoard {
            confirmed: true,
            ..Default::default()
        });
        let R::Error(error) = ask(&mut stream, 1, flash).await else {
            panic!("expected a refusal")
        };
        assert_eq!(error.code, "invalid_request");
    });
}
