use std::collections::HashMap;

use probe_rs::config::Registry;
use probe_rs::probe::fake_probe::FakeProbe;

use super::core::{C_DEBUGEN, C_HALT, DCRDR, DCRSR, DFSR, DHCSR, S_HALT, S_REGRDY, stopped};
use super::*;
use crate::Value;

const CHIP: &str = "STM32H723VG";
const RAM: u32 = 0x2400_0000;
const TOP: u32 = RAM + 0x1000;
const KEY: u32 = 0xa05f_0000;
const MASKINTS: u32 = 1 << 3;

fn layout() -> Layout {
    Layout {
        regions: regions(),
        core: CoreType::Armv7em,
    }
}

fn regions() -> Regions {
    let chip = Registry::from_builtin_families()
        .get_target_by_name(CHIP)
        .unwrap();
    Regions::new(&chip)
}

/// A core with its debug registers. Unset memory reads as zero.
#[derive(Default)]
struct FakeCore {
    words: HashMap<u64, u32>,
    /// By DCRSR selector.
    core: [u32; 21],
    control: u32,
    halted: bool,
    /// Debug events that stop the core together with the halt request.
    event: u32,
    ignores_halt: bool,
    /// The first read of this address fails.
    fails: Option<(u64, SourceError)>,
    unplugged: bool,
    writes: Vec<(u64, u32)>,
    narrow: Vec<(u64, RegisterWidth)>,
    opens: usize,
}

struct Port<'c>(&'c mut FakeCore);

impl MemoryDevice for FakeCore {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        self.opens += 1;
        if self.unplugged {
            return Err(SourceError::Disconnected);
        }
        Ok(Box::new(Port(self)))
    }
}

impl Memory for Port<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        let core = &mut *self.0;
        for (address, word) in (address..).step_by(4).zip(words) {
            if let Some((_, error)) = core.fails.take_if(|(at, _)| *at == address) {
                core.unplugged = error == SourceError::Disconnected;
                return Err(error);
            }
            *word = match address {
                DHCSR => core.control | S_REGRDY | if core.halted { S_HALT } else { 0 },
                _ => core.words.get(&address).copied().unwrap_or_default(),
            };
        }
        Ok(())
    }

    fn read_narrow(&mut self, address: u64, width: RegisterWidth) -> Result<u32, SourceError> {
        self.0.narrow.push((address, width));
        Ok(7)
    }

    fn write(&mut self, address: u64, value: &Value) -> Result<(), SourceError> {
        let &Value::U32(value) = value else {
            panic!("debug registers take words")
        };
        let core = &mut *self.0;
        core.writes.push((address, value));
        match address {
            DHCSR => {
                assert_eq!(value & 0xffff_0000, KEY);
                core.control = value & 0xffff;
                let halt = value & (C_HALT | C_DEBUGEN) == C_HALT | C_DEBUGEN;
                core.halted = halt && !core.ignores_halt;
                if core.halted {
                    *core.words.entry(DFSR).or_default() |= 1 | core.event;
                }
            }
            DCRSR => {
                assert!(core.halted, "a running core has no readable registers");
                core.words.insert(DCRDR, core.core[value as usize]);
            }
            other => panic!("unrequested write to {other:#x}"),
        }
        Ok(())
    }
}

impl FakeCore {
    fn new() -> Self {
        let mut core = Self::default();
        core.core[13] = TOP - 16;
        core.core[15] = 0x0800_0100;
        core.core[16] = 0x0100_0000;
        core.core[17] = TOP - 16;
        core
    }

    fn capture(&mut self, halt: Halt) -> Result<CoreSnapshot, Error> {
        core::capture(self, &regions(), CoreType::Armv7em, halt, 64)
    }

    fn control_writes(&self) -> Vec<u32> {
        let control = self.writes.iter().filter(|(at, _)| *at == DHCSR);
        control.map(|(_, value)| value & 0xffff).collect()
    }
}

#[test]
fn a_running_core_is_never_halted_without_consent() {
    let mut core = FakeCore::new();
    let error = core.capture(Halt::Never).unwrap_err();
    assert_eq!(error, Error::HaltRequired);
    assert_eq!(error.code(), "halt_required");
    assert_eq!(core.writes, []);
    layout().faults(&mut core).unwrap();
    layout().read_memory(&mut core, RAM.into(), 8).unwrap();
    read_register(&mut core, 0x4000_0000, RegisterWidth::Word).unwrap();
    assert_eq!(core.writes, []);
}

#[test]
fn a_capture_copies_registers_and_stacks_then_restores_debug_control() {
    let mut core = FakeCore::new();
    core.core[0] = 42;
    core.core[18] = RAM + 0x100;
    core.core[20] = 0x0201_4001;
    core.words.insert(u64::from(TOP) - 16, 0xdead_beef);
    let snapshot = core.capture(Halt::Allow).unwrap();
    assert!(matches!(snapshot.stop, Stop::Halted(_)));
    assert_eq!(core.control_writes(), [C_DEBUGEN | C_HALT, C_DEBUGEN, 0]);
    assert!(!core.halted);
    let registers = snapshot.registers;
    assert_eq!((registers.r[0], registers.pc), (42, 0x0800_0100));
    assert_eq!((registers.control, registers.faultmask), (2, 1));
    assert_eq!((registers.basepri, registers.primask), (0x40, 1));
    assert_eq!(registers.exception(), None);
    assert_eq!(registers.named().len(), 23);
    // The main stack ends at its pointer's region or the requested length.
    let sizes: Vec<_> = snapshot
        .stacks
        .iter()
        .map(|s| (s.address, s.bytes.len()))
        .collect();
    assert_eq!(sizes, [(TOP - 16, 64), (RAM + 0x100, 64)]);
    assert_eq!(snapshot.stacks[0].bytes[..4], [0xef, 0xbe, 0xad, 0xde]);
}

#[test]
fn a_debugger_that_enabled_halting_debug_keeps_its_settings() {
    let mut core = FakeCore::new();
    core.control = C_DEBUGEN | MASKINTS;
    core.capture(Halt::Allow).unwrap();
    assert_eq!(
        core.control_writes(),
        [C_DEBUGEN | MASKINTS | C_HALT, C_DEBUGEN | MASKINTS]
    );
}

#[test]
fn a_core_that_something_else_stopped_stays_stopped() {
    for halt in [Halt::Never, Halt::Allow] {
        let mut core = FakeCore::new();
        core.halted = true;
        core.control = C_DEBUGEN | C_HALT;
        assert_eq!(core.capture(halt).unwrap().stop, Stop::AlreadyStopped);
        assert!(core.control_writes().is_empty());
        core.fails = Some((u64::from(TOP) - 16, SourceError::Failed("fault".into())));
        core.capture(halt).unwrap_err();
        assert!(core.control_writes().is_empty());
        assert!(core.halted);
    }
    // A breakpoint wins the race with the halt request.
    let mut core = FakeCore::new();
    core.control = C_DEBUGEN;
    core.event = 1 << 1;
    assert_eq!(core.capture(Halt::Allow).unwrap().stop, Stop::DebugEvent);
    assert!(core.halted);
}

#[test]
fn a_failed_capture_resumes_the_core_on_a_fresh_interface() {
    let mut core = FakeCore::new();
    let failure = SourceError::Failed("stack fault".into());
    core.fails = Some((u64::from(TOP) - 16, failure.clone()));
    assert_eq!(core.capture(Halt::Allow).unwrap_err(), failure.into());
    assert!(!core.halted);
    assert_eq!(core.control, 0);
    // One to check the state, one for the capture and one for the release.
    assert_eq!(core.opens, 3);

    let mut core = FakeCore::new();
    core.ignores_halt = true;
    assert_eq!(core.capture(Halt::Allow), Err(Error::HaltTimeout));
    assert_eq!(core.control, 0, "the core could still stop later");
}

#[test]
fn an_unconfirmed_release_is_reported_with_its_cause() {
    let mut core = FakeCore::new();
    core.fails = Some((u64::from(TOP) - 16, SourceError::Disconnected));
    let error = core.capture(Halt::Allow).unwrap_err();
    assert_eq!(error.code(), "core_not_released");
    assert!(core.halted);
    let Error::NotReleased { cause, release } = &error else {
        panic!("{error}")
    };
    assert_eq!(cause.as_deref(), Some(&SourceError::Disconnected.into()));
    assert_eq!(*release, SourceError::Disconnected);
    assert!(error.to_string().contains("MAY STILL BE HALTED"));
}

#[test]
fn a_panic_during_a_capture_still_resumes_the_core() {
    let mut core = FakeCore::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        stopped::<()>(&mut core, Halt::Allow, |_| panic!("decoder bug"))
    }));
    assert!(result.is_err());
    assert!(!core.halted);
}

#[test]
fn memory_reads_are_bounded_and_keep_byte_order() {
    let mut core = FakeCore::new();
    core.words.insert(RAM.into(), 0x0403_0201);
    core.words.insert(u64::from(RAM) + 4, 0x0807_0605);
    let layout = layout();
    let mut read = |address, length| layout.read_memory(&mut core, address, length);
    assert_eq!(read(u64::from(RAM) + 1, 5).unwrap(), [2, 3, 4, 5, 6]);
    assert_eq!(read(0x0800_0000, 1).unwrap(), [0]);
    for (address, length) in [
        (0x4000_0000, 4),
        (DHCSR, 4),
        (0x23ff_ffff, 2),
        (u64::MAX, 2),
    ] {
        assert_eq!(
            read(address, length),
            Err(Error::OutsideMemory { address, length })
        );
    }
    for length in [0, MAX_MEMORY_BYTES + 1] {
        assert_eq!(read(RAM.into(), length).unwrap_err().code(), "too_long");
    }
}

#[test]
fn register_reads_use_the_exact_width_on_peripheral_buses_only() {
    let mut core = FakeCore::new();
    core.words.insert(0x4000_0004, 0x1234_5678);
    let mut read = |address, width| read_register(&mut core, address, width);
    assert_eq!(read(0x4000_0004, RegisterWidth::Word), Ok(0x1234_5678));
    assert_eq!(read(0x4000_0006, RegisterWidth::Half), Ok(7));
    assert_eq!(read(0x4000_0007, RegisterWidth::Byte), Ok(7));
    for (address, width) in [
        (0x4000_0002, RegisterWidth::Word),
        (0x4000_0001, RegisterWidth::Half),
        (RAM.into(), RegisterWidth::Word),
        (0xe010_0000, RegisterWidth::Word),
    ] {
        assert_eq!(read(address, width), Err(Error::InvalidRegister(address)));
    }
    assert_eq!(
        core.narrow,
        [
            (0x4000_0006, RegisterWidth::Half),
            (0x4000_0007, RegisterWidth::Byte)
        ]
    );
}

#[test]
fn fault_bits_name_their_cause_and_only_valid_addresses_are_shown() {
    let mut core = FakeCore::new();
    core.words.extend([
        (0xe000_ed04, 3),
        (0xe000_ed28, 1 << 9 | 1 << 15 | 1 << 25),
        (0xe000_ed2c, 1 << 30),
        (0xe000_ed34, 0x1111_1111),
        (0xe000_ed38, 0x2222_2222),
    ]);
    let report = fault::read(&mut Port(&mut core), CoreType::Armv7em).unwrap();
    assert_eq!(report.active.unwrap().to_string(), "HardFault");
    let bits: Vec<_> = report.causes.iter().map(|c| (c.register, c.bit)).collect();
    assert_eq!(
        bits,
        [
            ("CFSR", "PRECISERR"),
            ("CFSR", "DIVBYZERO"),
            ("HFSR", "FORCED")
        ]
    );
    assert_eq!(report.bus_address, Some(0x2222_2222));
    assert_eq!(report.memory_address, None);
    assert_eq!(report.registers.len(), 9);

    // Armv6-M and Cortex-M23 have no status registers to explain a HardFault.
    core.words.insert(0xe000_ed00, 0x411c_d200);
    for kind in [CoreType::Armv6m, CoreType::Armv8m] {
        let report = fault::read(&mut Port(&mut core), kind).unwrap();
        assert!(!report.detailed);
        assert!(report.causes.is_empty());
        assert_eq!(report.active.unwrap().number(), 3);
    }
    assert_eq!(
        Exception::new(0x0100_0000 | 21).unwrap().to_string(),
        "IRQ5"
    );
}

#[test]
fn an_inspector_holds_the_probe_until_it_drops_or_fails() {
    let selector: ProbeSelector = "0000:0000:inspection".parse().unwrap();
    let attach = |chip| {
        Inspector::connect(&selector, chip, SwdSpeed::Auto, || {
            Ok(FakeProbe::with_mocked_core().into_probe())
        })
    };
    let busy = Error::Target(crate::Error::ProbeBusy);
    let mut inspector = attach(CHIP).unwrap();
    assert_eq!(inspector.speed_khz(), 4000);
    assert_eq!(attach(CHIP).unwrap_err(), busy);
    assert_eq!(inspector.read_memory(RAM.into(), 4).unwrap(), [0; 4]);
    assert_eq!(
        inspector.capture(Halt::Never, 64).unwrap_err(),
        Error::HaltRequired
    );
    drop(inspector);
    let failure = crate::Error::Source(SourceError::Failed("no probe".into()));
    let result = Inspector::connect(&selector, CHIP, SwdSpeed::Auto, || Err(failure.clone()));
    assert_eq!(result.unwrap_err(), failure.into());
    assert!(attach("not a chip").is_err());
    drop(attach(CHIP).unwrap());
}

#[cfg(feature = "elf")]
mod trace {
    use super::*;

    const IMAGE: &[u8] = include_bytes!("../../../tests/fixtures/elf/unwind/unwind.elf");
    const HARD_FAULT: u32 = 3;

    // Addresses from the disassembly of unwind.elf.
    const DIVIDE: u32 = 0x0800_0036;
    const UPDATE_RETURN: u32 = 0x0800_004e;
    const RESET_RETURN: u32 = 0x0800_007a;
    const RECORD_STORE: u32 = 0x0800_0088;
    const HANDLER_RETURN: u32 = 0x0800_0094;
    const OPAQUE: u32 = 0x0800_0024;

    fn image() -> DebugImage {
        DebugImage::from_bytes(IMAGE).unwrap()
    }

    /// `update` called `control` with its frame directly below `top`.
    fn thread_stack(core: &mut FakeCore, top: u32) -> u32 {
        core.words.insert(u64::from(top) - 4, RESET_RETURN | 1);
        top - 16
    }

    fn stop_at(core: &mut FakeCore, pc: u32, lr: u32, sp: u32, exception: u32) -> CoreSnapshot {
        core.core[13] = sp;
        core.core[14] = lr;
        core.core[15] = pc;
        core.core[16] = 0x0100_0000 | exception;
        core.core[17] = sp;
        core::capture(core, &regions(), CoreType::Armv7em, Halt::Allow, 512).unwrap()
    }

    /// Exception entry in `control`, then `HardFault` calling `record`.
    fn fault(core: &mut FakeCore, frame: u32, main: u32, exc_return: u32, xpsr: u32) -> u32 {
        for (i, word) in [1, 2, 3, 4, 12, UPDATE_RETURN | 1, DIVIDE, xpsr]
            .into_iter()
            .enumerate()
        {
            core.words.insert(u64::from(frame) + 4 * i as u64, word);
        }
        core.words.insert(u64::from(main) - 4, exc_return);
        main - 8
    }

    fn names(trace: &Backtrace) -> Vec<Vec<&str>> {
        let functions = |f: &Frame| f.functions.len();
        assert!(trace.frames.iter().all(|f| functions(f) > 0));
        trace
            .frames
            .iter()
            .map(|f| f.functions.iter().map(|f| f.name.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_leaf_unwinds_through_inlined_code_to_the_entry_point() {
        let mut core = FakeCore::new();
        let sp = thread_stack(&mut core, TOP);
        let snapshot = stop_at(&mut core, DIVIDE, UPDATE_RETURN | 1, sp, 0);
        let trace = image().backtrace(&snapshot);
        assert_eq!(
            names(&trace),
            [vec!["divide", "control"], vec!["update"], vec!["Reset"]]
        );
        assert_eq!(trace.end, End::Outermost);
        assert!(trace.end.is_complete());
        let pcs: Vec<_> = trace.frames.iter().map(|f| (f.pc, f.sp, f.via)).collect();
        assert_eq!(
            pcs,
            [
                (DIVIDE, Some(sp), Via::Current),
                (UPDATE_RETURN, Some(sp), Via::Call),
                (RESET_RETURN, Some(TOP), Via::Call),
            ]
        );
        let divide = &trace.frames[0].functions[0];
        assert!(divide.file.as_ref().unwrap().ends_with("unwind.c"));
        assert_eq!(divide.line, Some(7));
        // The line of the call, not of the statement after it.
        assert_eq!(trace.frames[1].functions[0].line, Some(19));
    }

    #[test]
    fn a_fault_handler_unwinds_into_the_code_that_faulted() {
        // Main stack or process stack, with and without floating-point state,
        // and the padding word that keeps the frame 8-byte aligned.
        let process = RAM + 0x800;
        for (exc_return, top, extra, xpsr) in [
            (0xffff_fff9, TOP, 32, 0x0100_0000),
            (0xffff_ffe9, TOP, 104, 0x0100_0000),
            (0xffff_fffd, process, 32, 0x0100_0000),
            (0xffff_ffed, process, 104 + 4, 0x0100_0200),
        ] {
            let mut core = FakeCore::new();
            let sp = thread_stack(&mut core, top);
            let frame = sp - extra;
            let main = if top == process { TOP } else { frame };
            core.core[18] = if top == process { frame } else { 0 };
            let handler = fault(&mut core, frame, main, exc_return, xpsr);
            let snapshot = stop_at(
                &mut core,
                RECORD_STORE,
                HANDLER_RETURN | 1,
                handler,
                HARD_FAULT,
            );
            let trace = image().backtrace(&snapshot);
            assert_eq!(
                names(&trace),
                [
                    vec!["record"],
                    vec!["HardFault"],
                    vec!["divide", "control"],
                    vec!["update"],
                    vec!["Reset"]
                ],
                "{exc_return:#x}"
            );
            assert_eq!(trace.end, End::Outermost);
            let interrupted = &trace.frames[2];
            assert_eq!((interrupted.pc, interrupted.sp), (DIVIDE, Some(sp)));
            assert_eq!(interrupted.via, Via::Exception(Exception::new(HARD_FAULT)));
        }
    }

    #[test]
    fn a_trace_ends_where_the_evidence_does() {
        let image = image();
        let end = |pc, lr, sp| {
            let mut core = FakeCore::new();
            thread_stack(&mut core, TOP);
            let snapshot = stop_at(&mut core, pc, lr, sp, 0);
            let trace = image.backtrace(&snapshot);
            let last = trace.frames.last().unwrap();
            (trace.frames.len(), last.via, trace.end)
        };
        let sp = TOP - 16;
        // Assembly without frame information, and a jump to a bad pointer.
        assert_eq!(
            end(OPAQUE, UPDATE_RETURN | 1, sp),
            (2, Via::Guess, End::NoFrameInfo(OPAQUE))
        );
        assert_eq!(
            end(0x1000, UPDATE_RETURN | 1, sp),
            (2, Via::Guess, End::OutsideCode(0x1000))
        );
        assert_eq!(
            end(OPAQUE, 0x2400_0001, sp),
            (1, Via::Current, End::NoFrameInfo(OPAQUE))
        );
        assert_eq!(
            end(DIVIDE, UPDATE_RETURN, sp),
            (1, Via::Current, End::BadReturnAddress(UPDATE_RETURN))
        );
        assert_eq!(
            end(DIVIDE, DIVIDE | 1, sp),
            (1, Via::Current, End::Stuck(sp))
        );
        // A stack pointer outside RAM leaves nothing to read.
        assert_eq!(
            end(DIVIDE, UPDATE_RETURN | 1, 0x6000_0000),
            (2, Via::Call, End::StackNotCaptured(0x6000_0008))
        );
        // Cleared memory is not the start of a stack.
        assert_eq!(
            end(DIVIDE, UPDATE_RETURN | 1, RAM),
            (2, Via::Call, End::BadReturnAddress(0))
        );
        // Secure and nonsecure state differ, which adds registers to the frame.
        assert_eq!(
            end(DIVIDE, 0xffff_ffbd, sp),
            (1, Via::Current, End::BadReturnAddress(0xffff_ffbd))
        );
        assert_eq!(end(DIVIDE, u32::MAX, sp), (1, Via::Current, End::Outermost));
    }

    fn check(image: &DebugImage, port: &mut Port<'_>) -> Result<ImageMatch, Error> {
        layout().check_image(image, |address, length| Ok(copy(port, address, length)?))
    }

    #[test]
    fn another_build_is_rejected_by_its_flash_contents() {
        let mut core = FakeCore::new();
        let image = image();
        let base = 0x0800_0000;
        let file_offset = 0x100;
        let words = IMAGE[file_offset..].as_chunks().0;
        for (address, word) in (base..).step_by(4).zip(words).take(40) {
            core.words.insert(address, u32::from_le_bytes(*word));
        }
        let ImageMatch::Sampled(compared) = check(&image, &mut Port(&mut core)).unwrap() else {
            panic!("the fixture has code in flash")
        };
        assert_eq!(compared, 0x9e);
        *core.words.get_mut(&0x0800_0040).unwrap() ^= 1;
        assert_eq!(
            check(&image, &mut Port(&mut core)),
            Err(crate::Error::ArtifactMismatch.into())
        );
        assert_eq!(core.writes, []);
    }

    #[test]
    fn images_without_debug_data_still_name_the_current_function() {
        let mut image = image();
        image.frames = gimli::DebugFrame::from(gimli::EndianArcSlice::new(
            std::sync::Arc::from(&[][..]),
            gimli::RunTimeEndian::Little,
        ));
        let mut core = FakeCore::new();
        let sp = thread_stack(&mut core, TOP);
        let snapshot = stop_at(&mut core, DIVIDE, UPDATE_RETURN | 1, sp, 0);
        let trace = image.backtrace(&snapshot);
        assert_eq!(trace.frames.len(), 2);
        assert_eq!(trace.frames[1].via, Via::Guess);
        assert!(DebugImage::from_bytes(b"not an ELF").is_err());
    }
}
