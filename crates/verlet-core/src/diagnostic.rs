//! Explicit fault, register and backtrace captures of one Cortex-M core.
//!
//! These types hold plain data. They build without a probe driver, so a
//! recording can return them offline and in WebAssembly. Nothing here reads a
//! target, and no type has room for raw stack contents.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use crate::{Error, journal::Pending, owner::Shared};

/// Captures retained per [`DiagnosticJournal`] that falls behind.
pub const DIAGNOSTIC_CAPACITY: usize = 32;
/// Longest trace, counting inlined functions as part of their frame.
pub const MAX_FRAMES: usize = 128;
/// Most functions that one [`Trace`] holds across all its frames.
pub const MAX_FUNCTIONS: usize = 512;
/// Longest function name or source path of a [`Trace`], in bytes.
pub const MAX_NAME_BYTES: usize = 512;

const CPUID: u64 = 0xe000_ed00;
const ICSR: u64 = 0xe000_ed04;
/// SHCSR, CFSR, HFSR, DFSR, MMFAR, BFAR and AFSR are consecutive words.
const STATUS: u64 = 0xe000_ed24;
const STATUS_NAMES: [&str; 7] = ["SHCSR", "CFSR", "HFSR", "DFSR", "MMFAR", "BFAR", "AFSR"];
const DFSR: usize = 3;

const MMARVALID: u32 = 1 << 7;
const BFARVALID: u32 = 1 << 15;

/// Bits of CFSR, then HFSR. Reserved bits stay visible in the raw values.
const CFSR_BITS: &[(u32, &str, &str)] = &[
    (0, "IACCVIOL", "instruction fetch from a protected region"),
    (1, "DACCVIOL", "data access to a protected region"),
    (
        3,
        "MUNSTKERR",
        "MPU fault while unstacking on exception return",
    ),
    (
        4,
        "MSTKERR",
        "MPU fault while stacking on exception entry. The exception frame is unreliable",
    ),
    (
        5,
        "MLSPERR",
        "MPU fault during lazy floating-point state preservation",
    ),
    (8, "IBUSERR", "bus error on an instruction fetch"),
    (
        9,
        "PRECISERR",
        "bus error on the data access at the stacked PC",
    ),
    (
        10,
        "IMPRECISERR",
        "delayed bus error on a data access. The stacked PC is not the cause",
    ),
    (
        11,
        "UNSTKERR",
        "bus error while unstacking on exception return",
    ),
    (
        12,
        "STKERR",
        "bus error while stacking on exception entry. The exception frame is unreliable",
    ),
    (
        13,
        "LSPERR",
        "bus error during lazy floating-point state preservation",
    ),
    (16, "UNDEFINSTR", "undefined instruction"),
    (
        17,
        "INVSTATE",
        "invalid execution state, such as a jump to an address without the Thumb bit",
    ),
    (18, "INVPC", "invalid EXC_RETURN on exception return"),
    (
        19,
        "NOCP",
        "access to a disabled or absent coprocessor, such as the FPU",
    ),
    (20, "STKOF", "stack limit exceeded"),
    (24, "UNALIGNED", "unaligned access"),
    (25, "DIVBYZERO", "integer division by zero"),
];
const HFSR_BITS: &[(u32, &str, &str)] = &[
    (1, "VECTTBL", "bus error on a vector table read"),
    (30, "FORCED", "a configurable fault escalated to HardFault"),
    (
        31,
        "DEBUGEVT",
        "debug event with halting debug disabled, such as a BKPT instruction",
    ),
];

/// A nonzero exception number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exception(u16);

impl Exception {
    /// The IPSR or VECTACTIVE field. Zero is thread mode.
    pub(crate) fn new(status: u32) -> Option<Self> {
        let number = (status & 0x1ff) as u16;
        (number != 0).then_some(Self(number))
    }

    /// An exception number from 1 to 511.
    pub fn from_number(number: u32) -> Option<Self> {
        (number <= 0x1ff).then(|| Self::new(number)).flatten()
    }

    pub fn number(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for Exception {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.0 {
            1 => "Reset",
            2 => "NMI",
            3 => "HardFault",
            4 => "MemManage",
            5 => "BusFault",
            6 => "UsageFault",
            7 => "SecureFault",
            11 => "SVCall",
            12 => "DebugMonitor",
            14 => "PendSV",
            15 => "SysTick",
            n @ 16.. => return write!(f, "IRQ{}", n - 16),
            n => return write!(f, "exception {n}"),
        })
    }
}

/// One register as the core returned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawRegister {
    pub name: &'static str,
    pub address: u64,
    pub value: u32,
}

/// One set status bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultCause {
    pub register: &'static str,
    pub bit: &'static str,
    pub meaning: &'static str,
}

/// Fault evidence since the last reset or firmware clear.
///
/// The status bits are sticky. A set bit can describe a fault that firmware has
/// already handled, unless [`Self::active`] is a fault exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultReport {
    /// The exception in progress. `None` in thread mode.
    pub active: Option<Exception>,
    /// Set status bits. Empty when `detailed` is false.
    pub causes: Vec<FaultCause>,
    /// Faulting data address, valid only for some MemManage faults.
    pub memory_address: Option<u32>,
    /// Faulting data address, valid only for a precise bus fault.
    pub bus_address: Option<u32>,
    /// False on Armv6-M and Cortex-M23, which only have HardFault and no
    /// status registers to explain it.
    pub detailed: bool,
    pub registers: Vec<RawRegister>,
}

/// The fault status words of one core, as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultStatus {
    /// A core without configurable fault registers.
    Basic {
        /// Debug fault status.
        dfsr: u32,
    },
    /// Armv7-M and Armv8-M Mainline.
    Detailed {
        /// SHCSR, CFSR, HFSR, DFSR, MMFAR, BFAR and AFSR.
        words: [u32; 7],
        /// CFSR read again after the fault addresses. A running handler can
        /// clear the status while the addresses are read.
        confirmed: u32,
    },
}

impl FaultReport {
    /// Decode status words, whether they come from a core or a recording.
    pub fn decode(cpuid: u32, icsr: u32, status: FaultStatus) -> Self {
        let register = |name, address, value| RawRegister {
            name,
            address,
            value,
        };
        let mut report = Self {
            active: Exception::new(icsr),
            causes: Vec::new(),
            memory_address: None,
            bus_address: None,
            detailed: matches!(status, FaultStatus::Detailed { .. }),
            registers: vec![
                register("CPUID", CPUID, cpuid),
                register("ICSR", ICSR, icsr),
            ],
        };
        let at = |i: usize| STATUS + 4 * i as u64;
        match status {
            FaultStatus::Basic { dfsr } => {
                report
                    .registers
                    .push(register(STATUS_NAMES[DFSR], at(DFSR), dfsr));
            }
            FaultStatus::Detailed { words, confirmed } => {
                for (i, (name, value)) in STATUS_NAMES.into_iter().zip(words).enumerate() {
                    report.registers.push(register(name, at(i), value));
                }
                let [_, cfsr, hfsr, _, mmfar, bfar, _] = words;
                let valid = cfsr & confirmed;
                report.memory_address = (valid & MMARVALID != 0).then_some(mmfar);
                report.bus_address = (valid & BFARVALID != 0).then_some(bfar);
                report.causes = causes("CFSR", cfsr, CFSR_BITS)
                    .chain(causes("HFSR", hfsr, HFSR_BITS))
                    .collect();
            }
        }
        report
    }

    /// The [`FaultStatus::Detailed::confirmed`] word for the fault addresses
    /// that a recording marks as valid.
    pub fn confirmed(memory_address: bool, bus_address: bool) -> u32 {
        (u32::from(memory_address) * MMARVALID) | (u32::from(bus_address) * BFARVALID)
    }

    /// CPUID, ICSR and the status words that [`Self::decode`] turns into this
    /// report. `None` if the report did not come from it.
    pub fn raw(&self) -> Option<(u32, u32, FaultStatus)> {
        let values: Vec<_> = self.registers.iter().map(|r| r.value).collect();
        let (cpuid, icsr, status) = match values[..] {
            [cpuid, icsr, dfsr] => (cpuid, icsr, FaultStatus::Basic { dfsr }),
            [cpuid, icsr, ref words @ ..] => {
                let words: [u32; 7] = words.try_into().ok()?;
                let confirmed =
                    Self::confirmed(self.memory_address.is_some(), self.bus_address.is_some());
                (cpuid, icsr, FaultStatus::Detailed { words, confirmed })
            }
            _ => return None,
        };
        (Self::decode(cpuid, icsr, status) == *self).then_some((cpuid, icsr, status))
    }
}

fn causes(
    register: &'static str,
    value: u32,
    bits: &'static [(u32, &'static str, &'static str)],
) -> impl Iterator<Item = FaultCause> {
    bits.iter()
        .filter(move |(bit, ..)| value & (1 << bit) != 0)
        .map(move |&(_, bit, meaning)| FaultCause {
            register,
            bit,
            meaning,
        })
}

/// Why the core was stopped during a capture, and what happened to it after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It had stopped before the capture and stays stopped.
    AlreadyStopped,
    /// A breakpoint or another debug event stopped it just before the halt
    /// request took effect. It stays stopped.
    DebugEvent,
    /// Verlet stopped it for this long, then resumed it.
    Halted(Duration),
}

/// Integer registers of the interrupted context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreRegisters {
    /// R0 to R12.
    pub r: [u32; 13],
    /// The active stack pointer, equal to `msp` or `psp`.
    pub sp: u32,
    pub lr: u32,
    pub pc: u32,
    pub xpsr: u32,
    pub msp: u32,
    pub psp: u32,
    pub control: u8,
    pub faultmask: u8,
    pub basepri: u8,
    pub primask: u8,
}

impl CoreRegisters {
    /// The exception being handled. `None` in thread mode.
    pub fn exception(&self) -> Option<Exception> {
        Exception::new(self.xpsr)
    }

    /// Every register by its Arm name, in the order a debugger lists them.
    pub fn named(&self) -> Vec<(String, u32)> {
        let general = self
            .r
            .iter()
            .enumerate()
            .map(|(i, &v)| (format!("R{i}"), v));
        let rest = [
            ("SP", self.sp),
            ("LR", self.lr),
            ("PC", self.pc),
            ("XPSR", self.xpsr),
            ("MSP", self.msp),
            ("PSP", self.psp),
            ("CONTROL", self.control.into()),
            ("FAULTMASK", self.faultmask.into()),
            ("BASEPRI", self.basepri.into()),
            ("PRIMASK", self.primask.into()),
        ];
        general
            .chain(rest.map(|(name, value)| (name.to_owned(), value)))
            .collect()
    }
}

/// How the walk reached a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The program counter of the stopped core.
    Current,
    /// A return address recovered with call frame information.
    Call,
    /// The code that this exception interrupted, from the stacked registers.
    /// `None` if the handler's exception number was unknown.
    Exception(Option<Exception>),
    /// Only LR points here. Without frame information it can be left over from
    /// an earlier call. The walk ends with this frame.
    Guess,
}

/// A function at a frame's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// One physical stack frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The current instruction, or the return address for a caller.
    pub pc: u32,
    /// Unknown for a guessed frame.
    pub sp: Option<u32>,
    pub via: Via,
    /// Innermost inlined function first. Empty without a symbol.
    pub functions: Vec<Function>,
}

/// Why a trace has no more frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum End {
    /// The entry point, or LR's reset value, which marks the end of a stack.
    Outermost,
    /// The address is outside the image's code.
    OutsideCode(u32),
    /// The image has no call frame information for this address.
    NoFrameInfo(u32),
    /// The frame needs a stack word that the capture did not copy.
    StackNotCaptured(u32),
    /// The function kept no return address, as with a function that never returns.
    NoReturnAddress(u32),
    /// The recovered return address is not Thumb code or a known EXC_RETURN.
    BadReturnAddress(u32),
    /// The frame information uses a rule that Verlet does not evaluate.
    UnsupportedRule(u32),
    /// The stack pointer did not move toward older frames.
    Stuck(u32),
    /// The trace reached [`MAX_FRAMES`].
    Limit,
}

impl End {
    /// Whether the trace reached the start of the stack.
    pub fn is_complete(self) -> bool {
        self == Self::Outermost
    }

    /// Stable code for scripts.
    pub fn code(self) -> &'static str {
        match self {
            Self::Outermost => "outermost",
            Self::OutsideCode(_) => "outside_code",
            Self::NoFrameInfo(_) => "no_frame_info",
            Self::StackNotCaptured(_) => "stack_not_captured",
            Self::NoReturnAddress(_) => "no_return_address",
            Self::BadReturnAddress(_) => "bad_return_address",
            Self::UnsupportedRule(_) => "unsupported_rule",
            Self::Stuck(_) => "stuck",
            Self::Limit => "limit",
        }
    }

    /// The code or stack address that the reason names.
    pub fn address(self) -> Option<u32> {
        match self {
            Self::Outermost | Self::Limit => None,
            Self::OutsideCode(at)
            | Self::NoFrameInfo(at)
            | Self::StackNotCaptured(at)
            | Self::NoReturnAddress(at)
            | Self::BadReturnAddress(at)
            | Self::UnsupportedRule(at)
            | Self::Stuck(at) => Some(at),
        }
    }

    /// The reverse of [`Self::code`] and [`Self::address`].
    pub fn from_code(code: &str, address: Option<u32>) -> Option<Self> {
        Some(match (code, address) {
            ("outermost", None) => Self::Outermost,
            ("limit", None) => Self::Limit,
            ("outside_code", Some(at)) => Self::OutsideCode(at),
            ("no_frame_info", Some(at)) => Self::NoFrameInfo(at),
            ("stack_not_captured", Some(at)) => Self::StackNotCaptured(at),
            ("no_return_address", Some(at)) => Self::NoReturnAddress(at),
            ("bad_return_address", Some(at)) => Self::BadReturnAddress(at),
            ("unsupported_rule", Some(at)) => Self::UnsupportedRule(at),
            ("stuck", Some(at)) => Self::Stuck(at),
            _ => return None,
        })
    }
}

impl std::fmt::Display for End {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outermost => f.write_str("reached the start of the stack"),
            Self::OutsideCode(pc) => write!(f, "{pc:#010x} is outside the ELF's code"),
            Self::NoFrameInfo(pc) => write!(f, "the ELF has no .debug_frame entry for {pc:#010x}"),
            Self::StackNotCaptured(at) => write!(
                f,
                "the captured stack does not include {at:#010x}. Capture more stack, or suspect a corrupt stack pointer"
            ),
            Self::NoReturnAddress(pc) => {
                write!(
                    f,
                    "the function at {pc:#010x} did not save its return address"
                )
            }
            Self::BadReturnAddress(value) => {
                write!(f, "{value:#010x} is not a valid return address")
            }
            Self::UnsupportedRule(pc) => {
                write!(f, "unsupported frame rule at {pc:#010x}")
            }
            Self::Stuck(sp) => write!(f, "the next frame does not leave {sp:#010x}"),
            Self::Limit => write!(f, "stopped after {MAX_FRAMES} frames"),
        }
    }
}

/// Frames from the innermost outward, and the reason they end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backtrace {
    pub frames: Vec<Frame>,
    pub end: End,
}

/// What `Inspector::check_image` compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMatch {
    /// This many sampled bytes agree with the target. The rest is unchecked.
    Sampled(usize),
    /// The image has no code in the chip's internal flash to compare.
    Unchecked,
}

impl ImageMatch {
    /// This many sampled bytes, all equal.
    pub fn compared(bytes: usize) -> Self {
        match bytes {
            0 => Self::Unchecked,
            bytes => Self::Sampled(bytes),
        }
    }
}

/// A backtrace within recording bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    /// How far the image was compared with the target's flash.
    pub image: ImageMatch,
    pub backtrace: Backtrace,
    /// A function, name or path was cut to fit the bounds.
    pub clipped: bool,
}

impl Trace {
    /// Cut a backtrace to [`MAX_FRAMES`], [`MAX_FUNCTIONS`] and
    /// [`MAX_NAME_BYTES`]. A long name keeps its start and a long path its end.
    pub fn new(image: ImageMatch, mut backtrace: Backtrace) -> Self {
        let mut clipped = backtrace.frames.len() > MAX_FRAMES;
        backtrace.frames.truncate(MAX_FRAMES);
        let mut left = MAX_FUNCTIONS;
        let room = MAX_NAME_BYTES - "…".len();
        for frame in &mut backtrace.frames {
            clipped |= frame.functions.len() > left;
            frame.functions.truncate(left);
            left -= frame.functions.len();
            for function in &mut frame.functions {
                let name = &mut function.name;
                if name.len() > MAX_NAME_BYTES {
                    name.truncate(name.floor_char_boundary(room));
                    name.push('…');
                    clipped = true;
                }
                if let Some(file) = &mut function.file
                    && file.len() > MAX_NAME_BYTES
                {
                    let start = file.ceil_char_boundary(file.len() - room);
                    file.replace_range(..start, "…");
                    clipped = true;
                }
            }
        }
        Self {
            image,
            backtrace,
            clipped,
        }
    }

    /// Whether [`Self::new`] would keep every part.
    pub fn is_bounded(&self) -> bool {
        let frames = &self.backtrace.frames;
        let functions = || frames.iter().flat_map(|f| &f.functions);
        frames.len() <= MAX_FRAMES
            && functions().count() <= MAX_FUNCTIONS
            && functions().all(|f| {
                f.name.len() <= MAX_NAME_BYTES
                    && f.file.as_ref().is_none_or(|f| f.len() <= MAX_NAME_BYTES)
            })
    }
}

/// State copied during one stop, without the stack contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreReport {
    pub stop: Stop,
    /// The core had stopped executing after a fault inside a fault handler.
    pub locked_up: bool,
    pub registers: CoreRegisters,
    pub faults: FaultReport,
    /// Present if the capture was unwound with an image.
    pub trace: Option<Trace>,
}

/// What a user asked to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// Fault status, read without a halt.
    Fault(FaultReport),
    /// Registers and fault status of a stopped core, with an optional trace.
    Core(Box<CoreReport>),
}

/// One explicit capture. Both times use the session clock that schedules polls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// True when the board was simulated, including a simulated probe.
    pub simulated: bool,
    /// Session clock before the first transfer.
    pub started_us: u64,
    /// Session clock after the last transfer, before any unwinding. `None` if
    /// the session closed first.
    pub finished_us: Option<u64>,
    pub kind: DiagnosticKind,
}

impl Diagnostic {
    /// Check the bounds and consistency that a recording relies on.
    ///
    /// # Errors
    /// Rejects reversed times, a fault report that its registers do not
    /// explain and a trace that [`Trace::new`] would cut.
    pub fn check(&self) -> Result<(), Error> {
        let (faults, trace) = match &self.kind {
            DiagnosticKind::Fault(faults) => (faults, None),
            DiagnosticKind::Core(core) => (&core.faults, core.trace.as_ref()),
        };
        if self.finished_us.is_some_and(|t| t < self.started_us)
            || faults.raw().is_none()
            || !trace.is_none_or(Trace::is_bounded)
        {
            return Err(Error::InvalidMetadata("diagnostic"));
        }
        Ok(())
    }
}

/// One step of a [`DiagnosticJournal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticEvent {
    /// A capture published after the reader opened.
    Capture {
        /// Position since this reader opened, starting at zero.
        sequence: u64,
        /// Evidence shared by all readers.
        diagnostic: Arc<Diagnostic>,
    },
    /// The session discarded this many captures before the reader took them.
    Missed {
        /// Sequence of the first discarded capture.
        sequence: u64,
        /// Number of discarded captures.
        count: u64,
    },
}

#[derive(Default)]
pub(crate) struct Diagnostics {
    next_reader: u64,
    readers: BTreeMap<u64, Pending<Diagnostic>>,
}

impl Diagnostics {
    pub fn publish(&mut self, diagnostic: Diagnostic) {
        let diagnostic = Arc::new(diagnostic);
        for pending in self.readers.values_mut() {
            pending.push(Arc::clone(&diagnostic), DIAGNOSTIC_CAPACITY);
        }
    }
}

/// An independent reader of the captures published through one session.
///
/// It retains its newest [`DIAGNOSTIC_CAPACITY`] captures. Reading never
/// touches the target. Captures appear only when a user asks for one.
#[derive(Debug)]
pub struct DiagnosticJournal {
    shared: Shared,
    id: u64,
}

impl DiagnosticJournal {
    pub(crate) fn open(shared: Shared) -> Self {
        let id = shared.diagnostics(|d| {
            let id = d.next_reader;
            d.next_reader += 1;
            d.readers.insert(id, Pending::default());
            id
        });
        Self { shared, id }
    }

    /// Takes the next capture or loss report without waiting. Entries already
    /// published remain readable after the session closes.
    pub fn poll(&mut self) -> Option<DiagnosticEvent> {
        self.shared.diagnostics(|d| {
            let (sequence, entry) = d.readers.get_mut(&self.id)?.poll()?;
            Some(match entry {
                Ok(diagnostic) => DiagnosticEvent::Capture {
                    sequence,
                    diagnostic,
                },
                Err(count) => DiagnosticEvent::Missed { sequence, count },
            })
        })
    }
}

impl Drop for DiagnosticJournal {
    fn drop(&mut self) {
        self.shared.diagnostics(|d| d.readers.remove(&self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockTarget;

    const PRECISE: u32 = 1 << 9;

    fn faults(confirmed: u32) -> FaultReport {
        let words = [0, PRECISE | BFARVALID, 1 << 30, 0, 7, 0x4000_0010, 0];
        FaultReport::decode(0x411f_c271, 3, FaultStatus::Detailed { words, confirmed })
    }

    fn fault(started_us: u64) -> Diagnostic {
        Diagnostic {
            simulated: false,
            started_us,
            finished_us: Some(started_us),
            kind: DiagnosticKind::Fault(faults(BFARVALID)),
        }
    }

    fn trace(frames: Vec<Frame>) -> Backtrace {
        Backtrace {
            frames,
            end: End::Outermost,
        }
    }

    fn frame(functions: Vec<Function>) -> Frame {
        Frame {
            pc: 0x0800_0100,
            sp: None,
            via: Via::Call,
            functions,
        }
    }

    fn named(name: &str) -> Function {
        Function {
            name: name.into(),
            file: None,
            line: None,
        }
    }

    #[test]
    fn a_fault_report_survives_its_raw_words() {
        for confirmed in [0, BFARVALID, u32::MAX] {
            let report = faults(confirmed);
            assert_eq!(report.memory_address, None);
            assert_eq!(report.bus_address.is_some(), confirmed != 0);
            let (cpuid, icsr, status) = report.raw().unwrap();
            assert_eq!(FaultReport::decode(cpuid, icsr, status), report);
        }
        let basic = FaultReport::decode(0x410c_c200, 0, FaultStatus::Basic { dfsr: 1 });
        assert!(!basic.detailed && basic.raw().is_some());

        let mut edited = faults(0);
        edited.causes.clear();
        assert_eq!(edited.raw(), None);
        edited.registers.truncate(1);
        assert_eq!(edited.raw(), None);
    }

    #[test]
    fn a_trace_is_cut_to_its_bounds() {
        let small = Trace::new(
            ImageMatch::Unchecked,
            trace(vec![frame(vec![named("main")])]),
        );
        assert!(!small.clipped && small.is_bounded());

        let long = Function {
            name: "é".repeat(MAX_NAME_BYTES),
            file: Some(format!("{}/main.rs", "ü".repeat(MAX_NAME_BYTES))),
            line: Some(1),
        };
        let cut = Trace::new(ImageMatch::Unchecked, trace(vec![frame(vec![long])]));
        assert!(cut.clipped && cut.is_bounded());
        let function = &cut.backtrace.frames[0].functions[0];
        assert!(function.name.starts_with('é') && function.name.ends_with('…'));
        let file = function.file.as_ref().unwrap();
        assert!(file.starts_with('…') && file.ends_with("/main.rs"));

        let deep = trace(vec![frame(vec![named("f"); 5]); MAX_FRAMES + 1]);
        let cut = Trace::new(ImageMatch::Unchecked, deep);
        assert!(cut.clipped && cut.is_bounded());
        assert_eq!(cut.backtrace.frames.len(), MAX_FRAMES);
    }

    #[test]
    fn readers_get_later_captures_and_one_exact_loss_report() {
        let target = MockTarget::new("bench".parse().unwrap());
        let session = target.open().unwrap();
        assert_eq!(session.now_us(), Some(0));
        session.publish_diagnostic(fault(0)).unwrap();
        let mut slow = session.diagnostics();
        assert_eq!(slow.poll(), None);
        for n in 1..=DIAGNOSTIC_CAPACITY as u64 + 3 {
            // Every handle of the session publishes to the same readers.
            target.open().unwrap().publish_diagnostic(fault(n)).unwrap();
        }
        let mut late = session.diagnostics();
        let mut reversed = fault(9);
        reversed.finished_us = Some(8);
        assert!(session.publish_diagnostic(reversed).is_err());

        // Published captures stay readable after a disconnect.
        target.disconnect();
        assert_eq!(session.now_us(), None);
        assert_eq!(
            slow.poll(),
            Some(DiagnosticEvent::Missed {
                sequence: 0,
                count: 3
            })
        );
        for n in 3..DIAGNOSTIC_CAPACITY as u64 + 3 {
            let Some(DiagnosticEvent::Capture {
                sequence,
                diagnostic,
            }) = slow.poll()
            else {
                panic!("expected a capture")
            };
            assert_eq!((sequence, diagnostic.started_us), (n, n + 1));
        }
        assert_eq!(slow.poll(), None);
        assert_eq!(late.poll(), None);
        drop((slow, late));
        assert!(session.shared.diagnostics(|d| d.readers.is_empty()));
    }
}
