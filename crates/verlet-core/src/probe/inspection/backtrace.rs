//! Unwind a [`CoreSnapshot`] on the host with an ELF's call frame information.
//!
//! The walk stops at the first caller it cannot prove. It never scans the stack
//! for values that look like return addresses.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use gimli::{CfaRule, RegisterRule, RunTimeEndian, UnwindSection};
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol, SymbolKind};

use super::super::Memory;
use super::{CoreSnapshot, Error, Exception, Regions, copy};
use crate::elf;

/// Longest trace, counting inlined functions as part of their frame.
pub const MAX_FRAMES: usize = 128;

const SAMPLES: u64 = 16;
const SAMPLE_BYTES: usize = 64;

const SP: usize = 13;
const LR: usize = 14;

type Reader = gimli::EndianArcSlice<RunTimeEndian>;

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

/// What [`super::Inspector::check_image`] compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMatch {
    /// This many sampled bytes agree with the target. The rest is unchecked.
    Sampled(usize),
    /// The image has no code in the chip's internal flash to compare.
    Unchecked,
}

struct Code {
    start: u64,
    bytes: Vec<u8>,
}

/// The code, symbols and unwind tables of one firmware ELF.
pub struct DebugImage {
    code: Vec<Code>,
    executable: Vec<Range<u64>>,
    entry: u64,
    /// Sorted by address, one per address.
    symbols: Vec<(Range<u64>, String)>,
    pub(super) frames: gimli::DebugFrame<Reader>,
    lines: addr2line::Context<Reader>,
}

impl std::fmt::Debug for DebugImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DebugImage")
            .field("symbols", &self.symbols.len())
            .finish_non_exhaustive()
    }
}

/// Registers of the frame being unwound. `None` means unrecoverable.
#[derive(Clone, Copy)]
struct Context {
    registers: [Option<u32>; 15],
    pc: u32,
    /// Where the process stack stood before any thread frame was unwound.
    psp: u32,
    exception: Option<Exception>,
}

enum Step {
    Frame(Context, Via),
    Guess(u32, End),
    End(End),
}

fn is_exception_return(value: u32) -> bool {
    value >= 0xffff_ff80 && value != u32::MAX
}

impl DebugImage {
    /// Parse a 32-bit little-endian Arm executable. DWARF and symbols are
    /// optional. Without them the trace has fewer frames or names.
    ///
    /// # Errors
    /// Rejects other architectures and malformed or oversized images.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, elf::Error> {
        if bytes.len() as u64 > elf::MAX_FILE {
            return Err(elf::Error::Limit);
        }
        let file = object::File::parse(bytes)?;
        if !matches!(file, object::File::Elf32(_))
            || !file.is_little_endian()
            || file.architecture() != object::Architecture::Arm
            || file.kind() != object::ObjectKind::Executable
        {
            return Err(elf::Error::Malformed(
                "a backtrace requires a 32-bit little-endian Arm executable",
            ));
        }
        let mut remaining = elf::MAX_FILE;
        let mut load = |name: &str| -> Result<Reader, elf::Error> {
            let data = match file.section_by_name(name) {
                None => Cow::Borrowed(&[][..]),
                Some(section) => {
                    let data = section.compressed_data()?;
                    remaining = remaining
                        .checked_sub(data.uncompressed_size)
                        .ok_or(elf::Error::Limit)?;
                    data.decompress()?
                }
            };
            Ok(Reader::new(Arc::from(&*data), RunTimeEndian::Little))
        };
        let mut frames = gimli::DebugFrame::from(load(".debug_frame")?);
        frames.set_address_size(4);
        let lines = addr2line::Context::from_dwarf(gimli::Dwarf::load(|id| load(id.name()))?)?;
        let mut code = Vec::new();
        let mut executable = Vec::new();
        for segment in file.segments() {
            let object::SegmentFlags::Elf { p_flags, .. } = segment.flags() else {
                continue;
            };
            let bytes = segment.data()?;
            let start = segment.address();
            if p_flags.contains(object::elf::PF_X) {
                executable.push(start..start + segment.size());
            }
            if !p_flags.contains(object::elf::PF_W) {
                code.push(Code {
                    start,
                    bytes: bytes.to_vec(),
                });
            }
        }
        let mut symbols: Vec<_> = file
            .symbols()
            .filter(|s| s.kind() == SymbolKind::Text && !s.is_undefined())
            .filter_map(|s| {
                let start = s.address() & !1;
                let name = s.name().ok().filter(|name| !name.is_empty())?;
                Some((start..start + s.size(), name.to_owned()))
            })
            .collect();
        // Aliases share an address. Prefer one that has a size.
        symbols.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
        symbols.dedup_by_key(|(range, _)| range.start);
        Ok(Self {
            code,
            executable,
            entry: file.entry() & !1,
            symbols,
            frames,
            lines,
        })
    }

    fn contains(&self, address: u32) -> bool {
        self.executable.iter().any(|r| r.contains(&address.into()))
    }

    /// The sized symbol holding this address.
    fn symbol(&self, address: u32) -> Option<&(Range<u64>, String)> {
        let address = u64::from(address);
        let after = self.symbols.partition_point(|(r, _)| r.start <= address);
        self.symbols[..after]
            .last()
            .filter(|(range, _)| range.contains(&address))
    }

    fn functions(&self, address: u32) -> Vec<Function> {
        let mut functions = Vec::new();
        if let Ok(mut frames) = self.lines.find_frames(address.into()).skip_all_loads() {
            while let Ok(Some(frame)) = frames.next() {
                let name = frame
                    .function
                    .as_ref()
                    .and_then(|f| f.demangle().ok().map(Cow::into_owned))
                    // The outermost entry can have a line but no DWARF function.
                    .or_else(|| self.symbol_name(address));
                let location = frame.location;
                functions.push(Function {
                    name: name.unwrap_or_else(|| "<unknown>".into()),
                    file: location
                        .as_ref()
                        .and_then(|l| l.file)
                        .map(ToOwned::to_owned),
                    line: location.and_then(|l| l.line),
                });
            }
        }
        if functions.is_empty()
            && let Some(name) = self.symbol_name(address)
        {
            functions.push(Function {
                name,
                file: None,
                line: None,
            });
        }
        functions
    }

    fn symbol_name(&self, address: u32) -> Option<String> {
        let (_, name) = self.symbol(address)?;
        Some(addr2line::demangle_auto(name.as_str().into(), None).into_owned())
    }

    /// Compare evenly spaced samples of read-only flash contents.
    pub(super) fn check(
        &self,
        memory: &mut dyn Memory,
        regions: &Regions,
    ) -> Result<ImageMatch, Error> {
        let mut compared = 0;
        for Code { start, bytes } in &self.code {
            if bytes.is_empty() || Regions::end(&regions.flash, *start, bytes.len()).is_none() {
                continue;
            }
            // Small segments fit in the sample budget. Reading the whole
            // segment once avoids overlapping transfers and double counting.
            if bytes.len() <= SAMPLE_BYTES * SAMPLES as usize {
                if copy(memory, *start, bytes.len())? != *bytes {
                    return Err(crate::Error::ArtifactMismatch.into());
                }
                compared += bytes.len();
                continue;
            }
            let last = (bytes.len() - SAMPLE_BYTES) as u64;
            for i in 0..SAMPLES {
                let offset = last * i / (SAMPLES - 1);
                let at = offset as usize;
                if copy(memory, start + offset, SAMPLE_BYTES)? != bytes[at..at + SAMPLE_BYTES] {
                    return Err(crate::Error::ArtifactMismatch.into());
                }
                compared += SAMPLE_BYTES;
            }
        }
        Ok(match compared {
            0 => ImageMatch::Unchecked,
            n => ImageMatch::Sampled(n),
        })
    }

    /// Walk from the stopped instruction to the start of the stack.
    ///
    /// This runs on the host, so the core can already be running again. The
    /// image must match the target. See [`super::Inspector::check_image`].
    pub fn backtrace(&self, snapshot: &CoreSnapshot) -> Backtrace {
        let registers = &snapshot.registers;
        let mut context = Context {
            registers: std::array::from_fn(|i| {
                Some(match i {
                    SP => registers.sp,
                    LR => registers.lr,
                    i => registers.r[i],
                })
            }),
            pc: registers.pc,
            psp: registers.psp,
            exception: registers.exception(),
        };
        let mut frames = Vec::new();
        let mut via = Via::Current;
        loop {
            // A return address follows its call, which can be the last
            // instruction of the function.
            let exact = via != Via::Call;
            let at = context.pc.wrapping_sub(u32::from(!exact));
            frames.push(Frame {
                pc: context.pc,
                sp: context.registers[SP],
                via,
                functions: self.functions(at),
            });
            if frames.len() == MAX_FRAMES {
                return Backtrace {
                    frames,
                    end: End::Limit,
                };
            }
            let end = match self.step(snapshot, &context, at) {
                Step::Frame(next, how) => {
                    (context, via) = (next, how);
                    continue;
                }
                Step::Guess(pc, end) => {
                    frames.push(Frame {
                        pc,
                        sp: None,
                        via: Via::Guess,
                        functions: self.functions(pc.wrapping_sub(1)),
                    });
                    end
                }
                Step::End(end) => end,
            };
            return Backtrace { frames, end };
        }
    }

    fn step(&self, snapshot: &CoreSnapshot, context: &Context, at: u32) -> Step {
        let blocked = if self.contains(at) {
            End::NoFrameInfo(at)
        } else {
            End::OutsideCode(at)
        };
        let bases = gimli::BaseAddresses::default();
        let mut rows = gimli::UnwindContext::new();
        let row = self.contains(at).then(|| {
            self.frames.unwind_info_for_address(
                &bases,
                &mut rows,
                at.into(),
                gimli::DebugFrame::cie_from_offset,
            )
        });
        let Some(Ok(row)) = row else {
            return self.without_frame_info(snapshot, context, blocked);
        };
        let &CfaRule::RegisterAndOffset { register, offset } = row.cfa() else {
            return Step::End(End::UnsupportedRule(at));
        };
        let Some(base) = context
            .registers
            .get(usize::from(register.0))
            .copied()
            .flatten()
        else {
            return Step::End(End::UnsupportedRule(at));
        };
        let cfa = base.wrapping_add(offset as u32);
        let mut next = *context;
        for (i, value) in next.registers.iter_mut().enumerate() {
            if i == SP {
                *value = Some(cfa);
                continue;
            }
            *value = match row.register(gimli::Register(i as u16)) {
                // The procedure call standard preserves R4 to R11. A leaf still
                // holds its return address in LR.
                None => value.filter(|_| matches!(i, 4..=11 | LR)),
                Some(RegisterRule::SameValue) => *value,
                Some(RegisterRule::Undefined) => None,
                Some(RegisterRule::Offset(n)) => {
                    let address = cfa.wrapping_add(n as u32);
                    let word = snapshot.word(address);
                    if word.is_none() {
                        return Step::End(End::StackNotCaptured(address));
                    }
                    word
                }
                Some(RegisterRule::ValOffset(n)) => Some(cfa.wrapping_add(n as u32)),
                Some(RegisterRule::Register(from)) => context
                    .registers
                    .get(usize::from(from.0))
                    .copied()
                    .flatten(),
                Some(_) => return Step::End(End::UnsupportedRule(at)),
            };
        }
        let Some(target) = next.registers[LR] else {
            // Startup code has no caller even if it reused LR for a call.
            return Step::End(if self.is_entry(at) {
                End::Outermost
            } else {
                End::NoReturnAddress(at)
            });
        };
        // The reset value of LR. Zero is as likely to be cleared memory.
        if target == u32::MAX {
            return Step::End(End::Outermost);
        }
        if is_exception_return(target) {
            return Self::leave_exception(snapshot, next, target, cfa);
        }
        if target & 1 == 0 {
            return Step::End(End::BadReturnAddress(target));
        }
        let sp = context.registers[SP].unwrap_or(0);
        next.pc = target & !1;
        if cfa < sp || (cfa == sp && next.pc == context.pc) {
            return Step::End(End::Stuck(sp));
        }
        // The callee overwrote LR with this return address, so the caller's own
        // value survives only if the caller saved it.
        next.registers[LR] = None;
        Step::Frame(next, Via::Call)
    }

    fn is_entry(&self, address: u32) -> bool {
        self.symbol(address)
            .is_some_and(|(range, _)| range.contains(&self.entry))
    }

    /// LR alone can still identify a process stack, or suggest a caller.
    fn without_frame_info(&self, snapshot: &CoreSnapshot, context: &Context, end: End) -> Step {
        const PROCESS_STACK: u32 = 1 << 2;
        match context.registers[LR] {
            Some(lr) if is_exception_return(lr) && lr & PROCESS_STACK != 0 => {
                Self::leave_exception(snapshot, *context, lr, 0)
            }
            Some(lr) if lr & 1 != 0 && self.contains(lr & !1) && lr & !1 != context.pc => {
                Step::Guess(lr & !1, end)
            }
            _ => Step::End(end),
        }
    }

    /// Recover the registers that exception entry pushed.
    fn leave_exception(
        snapshot: &CoreSnapshot,
        mut context: Context,
        exc_return: u32,
        main: u32,
    ) -> Step {
        const SECURE_EXCEPTION: u32 = 1 << 0;
        const PROCESS_STACK: u32 = 1 << 2;
        const THREAD: u32 = 1 << 3;
        const BASIC_FRAME: u32 = 1 << 4;
        const DEFAULT_CALLEE_STACKING: u32 = 1 << 5;
        const SECURE_STACK: u32 = 1 << 6;
        // Only thread mode can use the process stack. A change of security state
        // adds registers to the frame, which this walk does not decode.
        let secure = exc_return & SECURE_EXCEPTION != 0;
        if exc_return & (THREAD | PROCESS_STACK) == PROCESS_STACK
            || exc_return & DEFAULT_CALLEE_STACKING == 0
            || secure != (exc_return & SECURE_STACK != 0)
        {
            return Step::End(End::BadReturnAddress(exc_return));
        }
        let base = if exc_return & PROCESS_STACK != 0 {
            context.psp
        } else {
            main
        };
        let mut words = [0; 8];
        for (i, word) in (0..).zip(&mut words) {
            let address = base.wrapping_add(4 * i);
            match snapshot.word(address) {
                Some(value) => *word = value,
                None => return Step::End(End::StackNotCaptured(address)),
            }
        }
        let [r0, r1, r2, r3, r12, lr, pc, xpsr] = words;
        for (i, value) in [(0, r0), (1, r1), (2, r2), (3, r3), (12, r12), (LR, lr)] {
            context.registers[i] = Some(value);
        }
        // S0 to S15, FPSCR and one reserved word follow the basic frame.
        let size = if exc_return & BASIC_FRAME != 0 {
            32
        } else {
            104
        };
        let padding = if xpsr & (1 << 9) != 0 { 4 } else { 0 };
        context.registers[SP] = Some(base.wrapping_add(size + padding));
        context.pc = pc & !1;
        let handler = std::mem::replace(&mut context.exception, Exception::new(xpsr));
        Step::Frame(context, Via::Exception(handler))
    }
}
