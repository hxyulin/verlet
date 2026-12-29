use std::cell::RefCell;

use probe_rs::architecture::arm::ap::CSW;
use probe_rs::architecture::arm::{ArmDebugInterface, ArmError, sequences::DefaultArmSequence};
use probe_rs::probe::DebugProbeError;
use probe_rs::probe::fake_probe::FakeProbe;
use probe_rs::{CoreType, MemoryInterface};

use super::cortex::*;
use super::*;

const CHIP: &str = "STM32H723VG";
const FLASH: u32 = 0x0800_0000;
const SECTOR: u64 = 0x2_0000;

/// A minimal Arm executable with one section per loaded segment.
fn elf(segments: &[(u32, &[u8])]) -> Vec<u8> {
    let count = segments.len() as u32;
    let sections = 52 + 32 * count;
    let mut offset = sections + 40 * (count + 2);
    let mut out = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    let half = |out: &mut Vec<u8>, v: u32| out.extend((v as u16).to_le_bytes());
    let words = |out: &mut Vec<u8>, v: &[u32]| {
        out.extend(v.iter().flat_map(|w| w.to_le_bytes()));
    };
    half(&mut out, 2);
    half(&mut out, 40);
    words(&mut out, &[1, 0, 52, sections, 0]);
    for v in [52, 32, count, 40, count + 2, count + 1] {
        half(&mut out, v);
    }
    let mut table = vec![0; 10];
    for (address, bytes) in segments {
        let size = bytes.len() as u32;
        words(&mut out, &[1, offset, *address, *address, size, size, 5, 4]);
        table.extend([0, 1, 2, *address, offset, size, 0, 0, 4, 0]);
        offset += size;
    }
    // Object files need a section name table, even an empty one.
    table.extend([0, 3, 0, 0, 7, 1, 0, 0, 1, 0]);
    words(&mut out, &table);
    for (_, bytes) in segments {
        out.extend(*bytes);
    }
    out
}

/// A vector table with a valid stack and entry, padded with a pattern.
fn firmware(base: u32, size: usize) -> Vec<u8> {
    let mut image: Vec<u8> = (0..size).map(|i| i as u8).collect();
    image[..4].copy_from_slice(&0x2002_0000_u32.to_le_bytes());
    image[4..8].copy_from_slice(&(base + 0x11).to_le_bytes());
    image
}

fn board() -> Board {
    Board::new(CHIP).unwrap()
}

fn plan(address: u32, size: usize) -> FlashPlan {
    board()
        .plan(&elf(&[(address, &firmware(address, size))]))
        .unwrap()
}

fn selector(name: &str) -> ProbeSelector {
    format!("1366:0101:board-{name}").parse().unwrap()
}

#[test]
fn a_boot_image_lists_its_sectors_and_the_data_it_destroys() {
    let plan = plan(FLASH, SECTOR as usize + 5);
    assert_eq!(
        plan.sectors(),
        [0, 1].map(|n| Sector {
            address: u64::from(FLASH) + n * SECTOR,
            size: SECTOR
        })
    );
    assert_eq!(plan.image_bytes(), SECTOR + 5);
    assert_eq!(plan.erased_bytes(), 2 * SECTOR);
    let address = FLASH.into();
    assert_eq!(plan.boot(), BootImpact::Replaced { address });
    let text = plan.warnings().join("\n");
    assert!(text.contains("Any bootloader there is lost"), "{text}");
    assert!(text.contains("hold 131067 bytes outside"), "{text}");
    assert_eq!(plan.warnings().len(), 2, "{text}");
}

#[test]
fn an_application_keeps_the_bootloader_unless_they_share_a_sector() {
    let plan = plan(FLASH + 0x2_0000, 64);
    let address = FLASH.into();
    assert_eq!(plan.boot(), BootImpact::Kept { address });
    assert!(!plan.sectors().iter().any(|s| s.address == address));
    assert!(plan.warnings()[0].contains("runs first after a reset"));

    let base = FLASH + 0x8000;
    let error = board()
        .plan(&elf(&[(base, &firmware(base, 64))]))
        .unwrap_err();
    assert_eq!(error.code(), "invalid_image");
    assert!(error.to_string().contains("shares that boot sector"));
}

#[test]
fn a_broken_vector_table_is_reported() {
    let warning = |image: &[u8]| {
        let plan = board().plan(&elf(&[(FLASH, image)])).unwrap();
        plan.warnings()[1].clone()
    };
    assert!(warning(&[0; 64]).contains("stack pointer 0x00000000"));
    let mut image = firmware(FLASH, 64);
    image[4] &= !1;
    assert!(warning(&image).contains("does not point at Thumb code"));
    assert!(warning(&image[..6]).contains("incomplete"));
}

#[test]
fn unusable_images_fail_before_a_probe_opens() {
    let reason = |elf: &[u8]| {
        let error = board().plan(elf).unwrap_err();
        assert_eq!(error.code(), "invalid_image");
        error.to_string()
    };
    assert!(reason(b"not an ELF").contains("32-bit ELF"));
    assert!(reason(&elf(&[])).contains("no loadable data"));
    assert!(reason(&elf(&[(0x2000_0000, &[1; 8])])).contains("not all in this chip's flash"));
    // The range starts in flash and runs past its end.
    assert!(reason(&elf(&[(0x080F_FFFC, &[1; 8])])).contains("0x080ffffc..0x08100004"));
    assert!(reason(&elf(&[(FLASH, &[1; 8]), (FLASH + 4, &[1; 8])])).contains("overlap"));
    let mut truncated = elf(&[(FLASH, &[1; 64])]);
    truncated.truncate(truncated.len() - 1);
    assert!(reason(&truncated).contains("truncated"));
    let mut other = elf(&[(FLASH, &[1; 64])]);
    other[18] = 243; // RISC-V
    assert!(reason(&other).contains("Arm executable"));

    assert_eq!(Board::new("nope").unwrap_err().code(), "unsupported_chip");
    let plan = plan(FLASH, 64);
    let error = Board::new("STM32F407VG").unwrap().check(&plan).unwrap_err();
    assert!(error.to_string().contains("STM32H723VG, not STM32F407VG"));
}

/// The review is only worth something if probe-rs erases the same sectors.
/// Its layout appears after attach and before the fake core rejects the flash
/// algorithm, so no simulated erase is needed.
#[test]
fn planned_sectors_match_the_pinned_probe_rs() {
    let cases: [(&str, &[(u32, usize)]); 4] = [
        (CHIP, &[(FLASH, 300)]),
        (CHIP, &[(FLASH, 64), (FLASH + 0x5_FFFE, 5)]),
        // This chip has 16, 64 and 128 KiB sectors.
        (
            "STM32F407VG",
            &[(FLASH, 0x4001), (FLASH + 0xFFFF, 0x1_0002)],
        ),
        ("nRF52840_xxAA", &[(0, 0x1001), (0x2_7FFF, 2)]),
    ];
    for (name, segments) in cases {
        let board = Board::new(name).unwrap();
        let images: Vec<_> = segments
            .iter()
            .map(|(address, size)| (*address, vec![0xA5; *size]))
            .collect();
        let parts: Vec<_> = images.iter().map(|(a, b)| (*a, b.as_slice())).collect();
        let plan = board.plan(&elf(&parts)).unwrap();

        let layout = RefCell::new(None);
        // The default Arm sequence avoids vendor unlocks that the fake lacks.
        let mut chip = board.chip.clone();
        chip.debug_sequence = DebugSequence::Arm(DefaultArmSequence::create());
        let mut session = FakeProbe::with_mocked_core()
            .into_probe()
            .attach(chip.clone(), Permissions::default())
            .unwrap();
        let mut options = DownloadOptions::default();
        options.progress = Events::new(|event| {
            if let ProgressEvent::FlashLayoutReady { flash_layout } = event {
                *layout.borrow_mut() = Some(flash_layout);
            }
        });
        let loader = plan.loader(&chip).unwrap();
        assert!(loader.commit(&mut session, options).is_err());
        let mut erased: Vec<_> = layout
            .take()
            .expect("layout before the first erase")
            .iter()
            .flat_map(|l| l.sectors())
            .map(|s| Sector {
                address: s.address(),
                size: s.size(),
            })
            .collect();
        erased.sort_by_key(|s| s.address);
        assert_eq!(erased, plan.sectors(), "{name}");
    }
}

const DBGMCU_CR: u64 = 0xE00E_1004;
const AIRCR: u64 = 0xE000_ED0C;
const VECTOR: u32 = FLASH + 0x10;

/// The Cortex-M debug registers that execution control depends on.
#[derive(Default)]
struct Core {
    debug: bool,
    halted: bool,
    maskints: bool,
    catch: bool,
    breakpoints: bool,
    lockup: bool,
    was_reset: bool,
    resets: u32,
    pc: u32,
    /// Faults to inject.
    no_catch: bool,
    stuck: bool,
    blank: bool,
    unreachable: bool,
    flash: Vec<u8>,
    writes: Vec<(u64, u32)>,
}

impl Core {
    fn stopped() -> Self {
        Self {
            debug: true,
            halted: true,
            breakpoints: true,
            pc: 0x0800_1234,
            ..Self::default()
        }
    }

    fn act(&mut self, action: Action) -> Result<CoreState, BoardError> {
        control(
            self,
            &*DefaultArmSequence::create(),
            CoreType::Armv7em,
            action,
        )
    }
}

impl MemoryInterface<ArmError> for Core {
    fn read_32(&mut self, address: u64, data: &mut [u32]) -> Result<(), ArmError> {
        if self.unreachable {
            return Err(ArmError::Timeout);
        }
        for (i, word) in data.iter_mut().enumerate() {
            let address = address + 4 * i as u64;
            *word = match address {
                DHCSR => {
                    let bit = |set, mask| if set { mask } else { 0 };
                    bit(self.debug, C_DEBUGEN)
                        | bit(self.halted, C_HALT | S_HALT | S_REGRDY)
                        | bit(self.maskints, 1 << 3)
                        | bit(self.lockup, S_LOCKUP)
                        | bit(std::mem::take(&mut self.was_reset), 1 << 25)
                }
                DEMCR => self.catch.into(),
                DCRDR => self.pc,
                _ => {
                    let at = (address - u64::from(FLASH)) as usize;
                    let byte = |i| self.flash.get(at + i).copied().unwrap_or(0xFF);
                    u32::from_le_bytes([byte(0), byte(1), byte(2), byte(3)])
                }
            };
        }
        Ok(())
    }

    fn write_32(&mut self, address: u64, data: &[u32]) -> Result<(), ArmError> {
        let &[word] = data else {
            panic!("control writes one register at a time")
        };
        self.writes.push((address, word));
        match address {
            DHCSR => {
                assert_eq!(word & 0xFFFF_0000, KEY);
                let maskints = word & (1 << 3) != 0;
                self.debug = word & C_DEBUGEN != 0;
                let halted = self.debug && word & C_HALT != 0 || self.stuck;
                assert!(maskints == self.maskints || halted, "unpredictable write");
                self.maskints = maskints;
                self.halted = halted;
            }
            DEMCR => self.catch = word & 1 != 0,
            FP_CTRL => self.breakpoints = word != FP_DISABLE,
            AIRCR => {
                assert_eq!(word, 0x05FA_0004);
                self.resets += 1;
                self.was_reset = true;
                self.lockup = self.blank;
                self.halted = self.debug && self.catch && !self.no_catch;
                self.pc = VECTOR;
            }
            DBGMCU_CR => {}
            DCRSR => assert!(self.halted && word == 15),
            _ => panic!("unexpected write to {address:#x}"),
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ArmError> {
        Ok(())
    }
    fn supports_native_64bit_access(&mut self) -> bool {
        false
    }
    fn supports_8bit_transfers(&self) -> Result<bool, ArmError> {
        Ok(false)
    }
    fn read_64(&mut self, _: u64, _: &mut [u64]) -> Result<(), ArmError> {
        unreachable!()
    }
    fn read_16(&mut self, _: u64, _: &mut [u16]) -> Result<(), ArmError> {
        unreachable!()
    }
    fn read_8(&mut self, _: u64, _: &mut [u8]) -> Result<(), ArmError> {
        unreachable!()
    }
    fn write_64(&mut self, _: u64, _: &[u64]) -> Result<(), ArmError> {
        unreachable!()
    }
    fn write_16(&mut self, _: u64, _: &[u16]) -> Result<(), ArmError> {
        unreachable!()
    }
    fn write_8(&mut self, _: u64, _: &[u8]) -> Result<(), ArmError> {
        unreachable!()
    }
}

impl ArmMemoryInterface for Core {
    fn fully_qualified_address(&self) -> FullyQualifiedApAddress {
        FullyQualifiedApAddress::v1_with_default_dp(0)
    }
    fn base_address(&mut self) -> Result<u64, ArmError> {
        unreachable!()
    }
    fn get_arm_debug_interface(&mut self) -> Result<&mut dyn ArmDebugInterface, DebugProbeError> {
        unreachable!()
    }
    fn generic_status(&mut self) -> Result<CSW, ArmError> {
        unreachable!()
    }
}

const RUNNING: CoreState = CoreState {
    halted: false,
    pc: None,
};

#[test]
fn reset_starts_the_firmware_with_no_debug_state_left() {
    // Another debugger left the core halted with a reset catch and breakpoints.
    let mut core = Core {
        catch: true,
        maskints: true,
        ..Core::stopped()
    };
    // The catch is cleared first, but the core can still come up halted.
    assert_eq!(core.act(Action::Reset), Ok(RUNNING));
    assert_eq!(core.resets, 1);
    assert!(!core.debug && !core.catch && !core.breakpoints && !core.halted);
}

#[test]
fn reset_and_halt_stops_at_the_reset_vector_and_clears_its_catch() {
    for mut core in [Core::default(), Core::stopped()] {
        let state = core.act(Action::ResetAndHalt).unwrap();
        assert_eq!(
            state,
            CoreState {
                halted: true,
                pc: Some(VECTOR)
            }
        );
        assert_eq!(core.resets, 1);
        assert!(core.halted && core.debug && !core.catch);
    }
}

#[test]
fn a_halted_core_never_resumes_on_its_way_into_reset() {
    let mut core = Core::stopped();
    core.act(Action::ResetAndHalt).unwrap();
    let reset = core.writes.iter().position(|w| w.0 == AIRCR).unwrap();
    assert!(
        core.writes[..reset]
            .iter()
            .all(|w| w.0 != DHCSR || w.1 & C_HALT != 0)
    );
}

#[test]
fn a_missed_catch_halts_the_core_and_still_reports_a_failure() {
    let mut core = Core {
        no_catch: true,
        ..Core::default()
    };
    let error = core.act(Action::ResetAndHalt).unwrap_err();
    assert_eq!(error.code(), "core_state");
    assert!(error.to_string().contains("is now halted"), "{error}");
    assert!(core.halted && !core.catch);
}

#[test]
fn run_resumes_a_halted_core_and_leaves_a_running_one_alone() {
    let mut core = Core {
        maskints: true,
        ..Core::stopped()
    };
    assert_eq!(core.act(Action::Run), Ok(RUNNING));
    assert_eq!(core.resets, 0);
    assert!(!core.debug && !core.breakpoints && !core.maskints);

    let mut core = Core {
        breakpoints: true,
        ..Core::default()
    };
    assert_eq!(core.act(Action::Run), Ok(RUNNING));
    assert!(core.writes.is_empty() && core.breakpoints);
}

#[test]
fn unconfirmed_states_are_errors() {
    let reason = |core: &mut Core, action| {
        let error = core.act(action).unwrap_err();
        assert_eq!(error.code(), "core_state");
        error.to_string()
    };
    let mut blank = Core {
        blank: true,
        ..Core::default()
    };
    assert!(reason(&mut blank, Action::Reset).contains("locked up"));
    let mut stuck = Core {
        stuck: true,
        ..Core::stopped()
    };
    assert!(reason(&mut stuck, Action::Run).contains("still halted"));

    let mut gone = Core {
        unreachable: true,
        ..Core::default()
    };
    let error = gone.act(Action::Reset).unwrap_err();
    assert_eq!(error.code(), "probe_error");
    assert!(gone.writes.is_empty());
}

#[test]
fn verify_reads_every_image_byte_without_a_single_write() {
    // An odd start and end exercise the partial words around the image.
    let address = FLASH + 0x2_0001;
    let image = firmware(address, 2051);
    let plan = board().plan(&elf(&[(address, &image)])).unwrap();
    let mut core = Core {
        flash: [vec![0; 0x2_0001], image].concat(),
        ..Core::default()
    };
    assert_eq!(verify(&mut core, &plan), Ok(2051));

    let last = core.flash.len() - 1;
    let expected = core.flash[last];
    core.flash[last] ^= 1;
    assert_eq!(
        verify(&mut core, &plan),
        Err(BoardError::Mismatch {
            address: u64::from(FLASH) + last as u64,
            expected,
            found: expected ^ 1,
        })
    );
    assert!(core.writes.is_empty());
}

/// Records the order of steps. A missing control result means success.
struct Script {
    program: Option<Result<Programmed, BoardError>>,
    control: Option<BoardError>,
    board: Result<BoardId, BoardError>,
    steps: Vec<String>,
}

impl Script {
    fn new(failure: Option<FlashPhase>, control: Option<BoardError>) -> Self {
        Self {
            program: Some(Ok(Programmed {
                failure: failure.map(|phase| (Some(phase), "no reply".into())),
                held: true,
            })),
            control,
            board: Err(gone()),
            steps: Vec::new(),
        }
    }

    fn flash(&mut self, after: AfterFlash) -> Result<CoreState, BoardError> {
        flash(self, &plan(FLASH, 64), after, &mut |_| {})
    }
}

impl Link for Script {
    fn identify(&mut self, _: &str) -> Result<BoardId, BoardError> {
        self.steps.push("identify".into());
        self.board.clone()
    }

    fn program(
        &mut self,
        _: &FlashPlan,
        _: &mut dyn FnMut(FlashProgress),
    ) -> Result<Programmed, BoardError> {
        self.steps.push("program".into());
        self.program.take().unwrap()
    }

    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        self.steps.push(action.to_string());
        self.control.take().map_or(
            Ok(CoreState {
                halted: action == Action::ResetAndHalt,
                pc: None,
            }),
            Err,
        )
    }
}

fn gone() -> BoardError {
    BoardError::Access("gone".into())
}

fn unconfirmed() -> BoardError {
    BoardError::State {
        action: Action::Reset,
        reason: "no reply".into(),
    }
}

#[test]
fn flash_ends_in_the_requested_state() {
    for (after, step) in [
        (AfterFlash::Run, "reset"),
        (AfterFlash::Halt, "reset and halt"),
    ] {
        let mut link = Script::new(None, None);
        let state = link.flash(after).unwrap();
        assert_eq!(state.halted, after == AfterFlash::Halt);
        assert_eq!(link.steps, ["program", step]);
    }
}

#[test]
fn a_plan_for_one_board_changes_no_other_and_no_unknown_one() {
    let id = |word| BoardId::from_words([word, 2, 3]).unwrap();
    let plan = plan(FLASH, 64).for_board(id(1));
    let unknown = BoardError::Unidentified("blank".into());
    for (board, code) in [
        (Ok(id(9)), "wrong_board"),
        (Err(unknown), "board_unidentified"),
        (Err(gone()), "probe_error"),
    ] {
        let mut link = Script::new(None, None);
        link.board = board;
        let error = flash(&mut link, &plan, AfterFlash::Run, &mut |_| {}).unwrap_err();
        assert_eq!(error.code(), code);
        assert_eq!(link.steps, ["identify"]);
    }
    let mut link = Script::new(None, None);
    link.board = Ok(id(1));
    flash(&mut link, &plan, AfterFlash::Run, &mut |_| {}).unwrap();
    assert_eq!(link.steps, ["identify", "program", "reset"]);
}

#[test]
fn a_failed_flash_holds_the_core_and_never_runs_it() {
    // A lost probe cannot end the hold, but a request that was sent might.
    for (control, state) in [
        (None, "The core is halted"),
        (Some(gone()), "The core is halted"),
        (Some(unconfirmed()), "The core state is unknown"),
    ] {
        let mut link = Script::new(Some(FlashPhase::Program), control);
        let error = link.flash(AfterFlash::Run).unwrap_err();
        assert_eq!(link.steps, ["program", "reset and halt"]);
        assert_eq!(error.code(), "flash_failed");
        let text = error.to_string();
        assert!(text.contains("program failed: no reply. Flash is incomplete"));
        assert!(text.ends_with(state), "{text}");
    }

    // The debug session never opened, so leave the board alone.
    let mut link = Script::new(None, None);
    link.program = Some(Err(gone()));
    assert_eq!(link.flash(AfterFlash::Run), Err(gone()));
    assert_eq!(link.steps, ["program"]);
}

#[test]
fn a_failed_final_step_says_that_flash_is_written_and_whether_it_ran() {
    for (control, state) in [
        (gone(), "has not run the new firmware"),
        (unconfirmed(), "The core state is unknown"),
    ] {
        let error = Script::new(None, Some(control))
            .flash(AfterFlash::Run)
            .unwrap_err();
        assert_eq!(error.code(), "flashed_not_started");
        let text = error.to_string();
        assert!(text.contains("written and verified"), "{text}");
        assert!(text.ends_with(state), "{text}");
    }
}

/// Repeats the default shutdown and records whether it released the core.
#[derive(Debug, Default)]
struct Shutdown(std::sync::Mutex<Vec<bool>>);

impl ArmDebugSequence for Shutdown {
    fn debug_core_stop(
        &self,
        memory: &mut dyn ArmMemoryInterface,
        core: CoreType,
    ) -> Result<(), ArmError> {
        DefaultArmSequence::create().debug_core_stop(memory, core)?;
        let halted = memory.read_word_32(DHCSR)? & S_HALT != 0;
        self.0.lock().unwrap().push(halted);
        Ok(())
    }
}

#[test]
fn closing_the_flash_session_does_not_release_the_core() {
    for held in [false, true] {
        let shutdown = Arc::new(Shutdown::default());
        let mut chip = board().chip;
        chip.debug_sequence = DebugSequence::Arm(if held {
            Arc::new(hold::HoldHalted(shutdown.clone()))
        } else {
            shutdown.clone()
        });
        let mut session = FakeProbe::with_mocked_core()
            .into_probe()
            .attach(chip, Permissions::default())
            .unwrap();
        session.core(0).unwrap().halt(HALT_TIMEOUT).unwrap();
        drop(session);
        // Without the hold, this shows the release that the hold prevents.
        assert_eq!(*shutdown.0.lock().unwrap(), [held]);
    }
}

#[test]
fn a_held_shutdown_still_restores_the_chip_debug_unit() {
    let mut core = Core::stopped();
    hold::HoldHalted(board().sequence)
        .debug_core_stop(&mut core, CoreType::Armv7em)
        .unwrap();
    assert!(core.halted && core.debug);
    assert_eq!(core.writes.len(), 1);
    assert_eq!(core.writes[0].0, DBGMCU_CR);
}

#[test]
fn one_lease_covers_the_operation_and_a_busy_probe_never_opens() {
    let board = board();
    let selector = selector("lease");
    let open = || Ok(FakeProbe::with_mocked_core().into_probe());
    let mut link = board.reserve(&selector, SwdSpeed::Auto, open).unwrap();
    // The fake core reads zeros. Two rounds reopen the probe under one lease.
    let zeros = board.plan(&elf(&[(FLASH, &[0; 64])])).unwrap();
    for _ in 0..2 {
        assert_eq!(link.memory(|memory| verify(memory, &zeros)), Ok(64));
        let refused = board
            .reserve(&selector, SwdSpeed::Auto, || panic!("opened a busy probe"))
            .err()
            .unwrap();
        assert_eq!(refused.code(), "probe_busy");
        assert!(refused.to_string().contains("Detach the session"));
    }
    drop(link);

    // A live session refuses board operations in the same way.
    let signal = crate::probe::F32Signal {
        id: "speed".parse().unwrap(),
        address: 0x2400_0000,
        unit: crate::Unit::RadiansPerSecond,
        max_rate_hz: None,
    };
    let session = crate::probe::ProbeTarget::connect(
        "bench".parse().unwrap(),
        &selector,
        CHIP,
        std::num::NonZeroU32::new(1000).unwrap(),
        crate::probe::AttachMode::MemAp,
        vec![signal],
        open,
    )
    .unwrap();
    let action = Action::Reset;
    let error = board
        .control(
            &Endpoint::Swd(selector.clone(), SwdSpeed::Auto),
            action,
            Confirmed::by_user(),
        )
        .unwrap_err();
    assert_eq!(error.code(), "probe_busy");
    drop(session);
    assert!(board.reserve(&selector, SwdSpeed::Auto, open).is_ok());
}

#[test]
fn a_failing_flash_algorithm_reports_its_cause_and_reopens_the_probe() {
    // The fake core accepts a debug session but never halts out of reset.
    let mut board = board();
    board.sequence = DefaultArmSequence::create();
    board.chip.debug_sequence = DebugSequence::Arm(DefaultArmSequence::create());
    let opened = RefCell::new(0);
    let mut link = board
        .reserve(&selector("algorithm"), SwdSpeed::Auto, || {
            *opened.borrow_mut() += 1;
            Ok(FakeProbe::with_mocked_core().into_probe())
        })
        .unwrap();
    let plan = plan(FLASH, 64);
    let error = flash(&mut link, &plan, AfterFlash::Run, &mut |_| {}).unwrap_err();
    assert_eq!(error.code(), "flash_failed");
    assert_eq!(*opened.borrow(), 2);
}

#[cfg(feature = "mock")]
#[test]
fn mock_flash_replaces_the_sector_and_reset_clears_the_fault() {
    use crate::probe::inspection::{Halt, Stop};
    let board = board();
    let endpoint = Endpoint::Mock(MockBoard::new().unwrap());
    let original = board.plan(MockBoard::ELF).unwrap();
    let replacement = board.plan(&elf(&[(FLASH, &firmware(FLASH, 64))])).unwrap();
    assert_eq!(
        board.verify(&endpoint, &original),
        Ok(original.image_bytes())
    );
    assert!(matches!(
        board.verify(&endpoint, &replacement),
        Err(BoardError::Mismatch { .. })
    ));
    let mut inspector = endpoint.inspect(CHIP).unwrap();
    assert_eq!(
        inspector.capture(Halt::Never, 4).unwrap_err().code(),
        "halt_required"
    );
    assert_eq!(inspector.faults().unwrap().active.unwrap().number(), 3);
    assert_eq!(
        board
            .verify(&endpoint.clone(), &original)
            .unwrap_err()
            .code(),
        "probe_busy"
    );
    drop(inspector);
    let mut phases = Vec::new();
    let state = board
        .flash(
            &endpoint,
            &replacement,
            AfterFlash::Halt,
            Confirmed::by_user(),
            &mut |p| phases.push(p.phase),
        )
        .unwrap();
    assert_eq!(
        phases,
        [FlashPhase::Erase, FlashPhase::Program, FlashPhase::Verify]
    );
    assert_eq!(state.pc, Some(FLASH + 16));
    assert_eq!(board.verify(&endpoint, &replacement), Ok(64));
    let mut inspector = endpoint.inspect(CHIP).unwrap();
    assert_eq!(
        inspector.read_memory(u64::from(FLASH) + 64, 32).unwrap(),
        [0xff; 32]
    );
    let snap = inspector.capture(Halt::Never, 4).unwrap();
    assert_eq!(snap.stop, Stop::AlreadyStopped);
    assert_eq!(snap.registers.pc, FLASH + 16);
    assert!(snap.faults.active.is_none() && snap.faults.causes.is_empty());
    #[cfg(feature = "elf")]
    {
        let image = crate::probe::inspection::DebugImage::from_bytes(MockBoard::ELF).unwrap();
        assert_eq!(
            inspector.check_image(&image).unwrap_err().code(),
            "artifact_mismatch"
        );
    }
    drop(inspector);
    board
        .control(&endpoint, Action::Run, Confirmed::by_user())
        .unwrap();
    assert_eq!(
        endpoint
            .inspect(CHIP)
            .unwrap()
            .capture(Halt::Never, 4)
            .unwrap_err()
            .code(),
        "halt_required"
    );
}

#[cfg(feature = "mock")]
#[test]
fn a_mock_board_refuses_a_plan_for_another_one() {
    let board = board();
    let endpoint = Endpoint::Mock(MockBoard::new().unwrap());
    let original = board.plan(MockBoard::ELF).unwrap();
    let replacement = board.plan(&elf(&[(FLASH, &firmware(FLASH, 64))])).unwrap();
    let flash = |id| {
        let plan = replacement.clone().for_board(id);
        let consent = Confirmed::by_user();
        board.flash(&endpoint, &plan, AfterFlash::Run, consent, &mut |_| {})
    };
    let found = board.identify(&endpoint).unwrap();
    let expected = BoardId::from_words([1, 2, 3]).unwrap();
    assert_eq!(
        flash(expected),
        Err(BoardError::WrongBoard { expected, found })
    );
    board.verify(&endpoint, &original).unwrap();
    flash(found).unwrap();
    board.verify(&endpoint, &replacement).unwrap();
}
