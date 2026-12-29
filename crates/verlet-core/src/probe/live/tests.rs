use super::super::board::CoreState;
use web_time::Duration;

use probe_rs::probe::fake_probe::FakeProbe;

use super::*;
use crate::diagnostic::{DiagnosticEvent, DiagnosticJournal, Stop};
use crate::probe::board::{BootImpact, MockBoard};
use crate::probe::{
    AttachMode, F32Signal, Link, ProbeLayout, ProbeTarget, SharedLink, board::FlashPhase, link,
};
use crate::{Receive, Runtime, SessionId, Unit, mock_profile};

const CHIP: &str = "STM32H723VG";
const WAIT: Duration = Duration::from_secs(5);
const PROFILE: &str = r#"
[target]
id = "h723"
chip = "STM32H723VG"

[[signals]]
id = "speed"
type = "f32"
source = { constant = 2.5 }
"#;

fn selector(name: &str) -> ProbeSelector {
    format!("0000:0000:live-{name}").parse().unwrap()
}

fn layout() -> ProbeLayout {
    let signal = F32Signal {
        id: "speed".parse().unwrap(),
        address: 0x2400_2000,
        unit: Unit::RadiansPerSecond,
        max_rate_hz: Some(500),
    };
    ProbeLayout::new("board".parse().unwrap(), CHIP, vec![signal])
        .unwrap()
        .with_mock_ram(vec![(0x2400_2000, 2.5f32.to_bits())])
}

fn profile(runtime: &Runtime) -> SessionId {
    runtime
        .attach_mock(mock_profile::target(PROFILE).unwrap())
        .unwrap()
}

fn published(journal: &mut DiagnosticJournal) -> Vec<Arc<Diagnostic>> {
    std::iter::from_fn(|| journal.poll())
        .map(|event| match event {
            DiagnosticEvent::Capture { diagnostic, .. } => diagnostic,
            other => panic!("expected a capture, got {other:?}"),
        })
        .collect()
}

/// Every tool, on a session that keeps running throughout.
fn exercise(session: &Session) {
    let board = session.board().unwrap();
    assert!(board.simulated());
    let mut journal = session.diagnostics();
    let image = DebugImage::from_bytes(MockBoard::ELF).unwrap();
    let refused = board.capture(Halt::Never, 64).unwrap_err();
    assert_eq!(refused.code(), "halt_required");
    assert_eq!(published(&mut journal), []);

    let faults = board.faults().unwrap();
    let DiagnosticKind::Fault(report) = &faults.kind else {
        panic!("{faults:?}")
    };
    assert!(report.causes.iter().any(|c| c.bit == "DIVBYZERO"));
    let traced = board.backtrace(&image, Halt::Allow, 4096).unwrap();
    let DiagnosticKind::Core(core) = &traced.kind else {
        panic!("{traced:?}")
    };
    assert!(matches!(core.stop, Stop::Halted(_)));
    let trace = core.trace.as_ref().unwrap();
    assert!(matches!(trace.image, ImageMatch::Sampled(n) if n > 0));
    assert!(trace.backtrace.end.is_complete());
    let core = board.capture(Halt::Allow, 4).unwrap();
    // One record for each request, in order, with the caller's own values.
    let records = published(&mut journal);
    assert_eq!(records.len(), 3);
    for (record, returned) in records.iter().zip([&faults, &traced, &core]) {
        assert_eq!(&**record, returned);
    }

    assert_eq!(
        board
            .read_register(0x4001_1000, RegisterWidth::Word)
            .unwrap(),
        0xd
    );
    assert_eq!(board.read_memory(0x0800_0000, 5000).unwrap().len(), 5000);
    // The end of RAM is checked before the first of several turns.
    let outside = board.read_memory(0x2400_0000, MAX_MEMORY_BYTES + 1);
    assert_eq!(outside.unwrap_err().code(), "too_long");
    let outside = board.read_memory(0x0800_0000 + 1024 * 1024 - 2048, 4096);
    assert_eq!(outside.unwrap_err().code(), "outside_memory");

    let plan = Board::new(CHIP).unwrap().plan(MockBoard::ELF).unwrap();
    assert_eq!(board.verify(&plan).unwrap(), plan.image_bytes());
    let halted = board
        .control(Action::ResetAndHalt, Confirmed::by_user())
        .unwrap();
    assert!(halted.core.halted && !halted.session_ended);
    // A stopped core needs no consent, and the fault is gone.
    let DiagnosticKind::Core(core) = board.capture(Halt::Never, 4).unwrap().kind else {
        panic!("expected a core report")
    };
    assert_eq!(core.stop, Stop::AlreadyStopped);
    assert!(core.faults.causes.is_empty());
    for action in [Action::Run, Action::Reset] {
        assert!(!board.ends_session(action));
        let change = board.control(action, Confirmed::by_user()).unwrap();
        assert!(!change.core.halted && !change.session_ended);
    }

    // Another image takes effect in place. The old one no longer matches.
    let mut data = plan.data().to_vec();
    let last = data[0].1.last_mut().unwrap();
    *last = !*last;
    let other = Board::new(CHIP).unwrap().plan_segments(data).unwrap();
    assert!(matches!(other.boot(), BootImpact::Replaced { .. }));
    let mut phases = Vec::new();
    let change = board
        .flash(
            &other,
            AfterFlash::Halt,
            Confirmed::by_user(),
            &mut |step| phases.push(step.phase),
        )
        .unwrap();
    assert!(change.core.halted && !change.session_ended && !board.ended());
    assert_eq!(
        phases,
        [FlashPhase::Erase, FlashPhase::Program, FlashPhase::Verify]
    );
    assert_eq!(board.verify(&plan).unwrap_err().code(), "verify_mismatch");
    assert_eq!(
        board.check_image(&image).unwrap_err().code(),
        "artifact_mismatch"
    );
    let clone = session.board().unwrap();
    clone.verify(&other).unwrap();
}

#[test]
fn a_profile_session_has_one_lasting_board_and_keeps_its_signals() {
    let runtime = Runtime::new();
    let session = runtime.client().open(profile(&runtime)).unwrap();
    let mut watch = session.watch(&"speed".parse().unwrap(), 100).unwrap();
    exercise(&session);
    assert!(matches!(watch.recv_timeout(WAIT), Ok(Receive::Event(_))));
    let board = session.board().unwrap();
    runtime.shutdown().unwrap();
    assert!(board.ended());
    assert!(board.faults().is_err());
    let after = board.control(Action::Reset, Confirmed::by_user());
    assert_eq!(after.unwrap_err(), BoardError::Closed);
}

#[test]
fn a_simulated_probe_serves_every_tool_between_polls() {
    let runtime = Runtime::new();
    let id = runtime
        .attach_mock_probe(
            layout(),
            selector("tools"),
            SwdSpeed::Auto,
            AttachMode::MemAp,
        )
        .unwrap();
    let session = runtime.client().open(id).unwrap();
    let mut watch = session.watch(&"speed".parse().unwrap(), 500).unwrap();
    exercise(&session);
    assert!(matches!(watch.recv_timeout(WAIT), Ok(Receive::Event(_))));
    // A reset keeps RAM, so the watched value survives.
    let reading = session.read(&"speed".parse().unwrap()).unwrap();
    assert_eq!(reading.value, crate::Value::F32(2.5));
}

#[test]
fn a_dropped_capture_is_published_once_with_its_own_times() {
    let runtime = Runtime::new();
    let session = runtime.client().open(profile(&runtime)).unwrap();
    let mut journal = session.diagnostics();
    let held = session.board().unwrap().hold(Halt::Allow, 64).unwrap();
    let expected = held.diagnostic();
    assert_eq!(published(&mut journal), []);
    drop(held);
    assert_eq!(*published(&mut journal)[0], expected);
    assert_eq!(published(&mut journal), []);
}

/// An attachment that takes the path of a physical probe. The fake core
/// answers a run, and no test here lets it reach USB.
fn physical(name: &str) -> (ProbeTarget, SharedLink) {
    let layout = layout().with_mock_ram(vec![]);
    let link = Arc::clone(&layout.link);
    let mut target = layout
        .connect(
            &selector(name),
            SwdSpeed::Auto,
            AttachMode::MemAp,
            || Ok(FakeProbe::with_mocked_core().into_probe()),
            &|| false,
        )
        .unwrap();
    link.lock().unwrap().as_mut().unwrap().simulated = None;
    let catalog = Arc::make_mut(target.owner.session.probe.as_mut().unwrap());
    catalog.connection.as_mut().unwrap().simulated = false;
    target.owner.enable_queue(false).unwrap();
    (target, link)
}

fn take(link: &SharedLink) -> Link {
    link.lock().unwrap().take().unwrap()
}

/// Answers control requests without a core. The link stays idle beside it.
struct Controlled(Result<CoreState, BoardError>, Vec<Action>);

struct Zeros;

impl crate::probe::Memory for Zeros {
    fn read(&mut self, _: u64, words: &mut [u32]) -> Result<(), SourceError> {
        words.fill(0);
        Ok(())
    }
}

impl MemoryDevice for Controlled {
    fn open(&mut self) -> Result<Box<dyn crate::probe::Memory + '_>, SourceError> {
        Ok(Box::new(Zeros))
    }

    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        self.1.push(action);
        self.0.clone()
    }
}

const RUNNING: CoreState = CoreState {
    halted: false,
    pc: None,
};

/// Serve one attachment until it ends, as the runtime's worker does.
fn serve(
    name: &str,
    answer: Result<CoreState, BoardError>,
    client: impl FnOnce(&Session) + Send,
) -> Vec<Action> {
    let (target, link) = physical(name);
    let session = target.open().unwrap();
    let mut device = Controlled(answer, Vec::new());
    std::thread::scope(|scope| {
        let device = &mut device;
        scope.spawn(move || {
            let link = take(&link);
            if let Some(ending) = target.owner.run_probe(device) {
                ending(link);
            }
        });
        client(&session);
        session.shared.disconnect();
    });
    device.1
}

#[test]
fn a_physical_reset_ends_the_session_and_frees_the_probe_before_it_returns() {
    let sent = serve("reset", Ok(RUNNING), |session| {
        let board = session.board().unwrap();
        assert!(!board.simulated() && board.ends_session(Action::Reset));
        let mut watch = session.watch(&"speed".parse().unwrap(), 1).unwrap();
        let change = board.control(Action::Reset, Confirmed::by_user()).unwrap();
        assert!(change.session_ended && board.ended());
        drop(link::Lease::reserve(&selector("reset")).unwrap());
        let again = board.control(Action::Reset, Confirmed::by_user());
        assert_eq!(again.unwrap_err(), BoardError::Closed);
        let end = std::iter::repeat_with(|| watch.recv_timeout(WAIT)).find_map(Result::err);
        assert_eq!(end.unwrap().code(), "disconnected");
    });
    assert_eq!(sent, [Action::Reset]);
}

#[test]
fn reset_and_halt_stays_attached_until_the_new_boot_runs() {
    let sent = serve("halt", Ok(RUNNING), |session| {
        let board = session.board().unwrap();
        let run = || board.control(Action::Run, Confirmed::by_user()).unwrap();
        assert!(!run().session_ended);
        let halt = board
            .control(Action::ResetAndHalt, Confirmed::by_user())
            .unwrap();
        assert!(!halt.session_ended && !board.ended());
        assert!(session.board().unwrap().ends_session(Action::Run));
        assert!(run().session_ended && board.ended());
    });
    assert_eq!(sent, [Action::Run, Action::ResetAndHalt, Action::Run]);
}

#[test]
fn only_a_reset_that_may_have_reached_the_core_ends_the_session() {
    let unsent = BoardError::Access("no answer".into());
    serve("unsent", Err(unsent.clone()), |session| {
        let board = session.board().unwrap();
        let result = board.control(Action::Reset, Confirmed::by_user());
        assert_eq!(result.unwrap_err(), unsent);
        assert!(!board.ended());
    });
    let unclear = BoardError::State {
        action: Action::Reset,
        reason: "locked up".into(),
    };
    serve("unclear", Err(unclear.clone()), |session| {
        let board = session.board().unwrap();
        let result = board.control(Action::Reset, Confirmed::by_user());
        assert_eq!(result.unwrap_err(), unclear);
        assert!(board.ended());
    });
}

#[test]
fn a_flash_reuses_the_lease_of_the_session_it_closed() {
    let (target, shared) = physical("flash");
    let name = selector("flash");
    let board = Board::new(CHIP).unwrap();
    let plan = board.plan(MockBoard::ELF).unwrap();
    let link = take(&shared);
    drop(target);
    let mut opened = 0;
    let result = board.flash_after(
        link,
        SwdSpeed::Auto,
        &plan,
        AfterFlash::Run,
        &mut |_| panic!("nothing was flashed"),
        |asked| {
            opened += 1;
            assert_eq!(asked, &name);
            assert_eq!(link::Lease::reserve(asked).err(), Some(Error::ProbeBusy));
            Err(Error::Source(SourceError::Disconnected))
        },
    );
    assert_eq!(result.unwrap_err().code(), "probe_error");
    assert_eq!(opened, 1);
    drop(link::Lease::reserve(&name).unwrap());
}

#[test]
fn a_simulated_link_never_becomes_a_probe_to_flash_through() {
    let layout = layout();
    let shared = Arc::clone(&layout.link);
    let _target = layout
        .connect(
            &selector("sealed"),
            SwdSpeed::Auto,
            AttachMode::MemAp,
            || Ok(FakeProbe::with_mocked_core().into_probe()),
            &|| false,
        )
        .unwrap();
    let board = Board::new(CHIP).unwrap();
    let plan = board.plan(MockBoard::ELF).unwrap();
    let result = board.flash_after(
        take(&shared),
        SwdSpeed::Auto,
        &plan,
        AfterFlash::Run,
        &mut |_| {},
        |_| panic!("opened a probe for a simulated board"),
    );
    assert!(result.unwrap_err().to_string().contains("simulated"));
}

#[test]
fn a_plan_for_another_chip_leaves_the_session_open() {
    serve("chip", Ok(RUNNING), |session| {
        let board = session.board().unwrap();
        let plan = Board::new("STM32F407VG")
            .unwrap()
            .plan(MockBoard::ELF)
            .unwrap();
        let result = board.flash(&plan, AfterFlash::Run, Confirmed::by_user(), &mut |_| {});
        assert_eq!(result.unwrap_err().code(), "invalid_image");
        assert!(!board.ended());
    });
}

#[test]
fn an_unidentified_board_leaves_the_session_open() {
    let sent = serve("unidentified", Ok(RUNNING), |session| {
        let board = session.board().unwrap();
        let id = crate::probe::board::BoardId::from_words([1, 2, 3]).unwrap();
        let plan = Board::new(CHIP).unwrap().plan(MockBoard::ELF).unwrap();
        let plan = plan.for_board(id);
        let result = board.flash(&plan, AfterFlash::Run, Confirmed::by_user(), &mut |_| {});
        assert_eq!(result.unwrap_err().code(), "board_unidentified");
        assert!(!board.ended());
    });
    assert_eq!(sent, []);
}
