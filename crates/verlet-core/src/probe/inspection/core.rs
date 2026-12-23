//! Stop a core, copy its state and let it run again.

use std::time::{Duration, Instant};

use probe_rs_target::CoreType;

use super::super::{Memory, MemoryDevice, SourceError};
use super::{Error, Exception, FaultReport, Halt, MAX_STACK_BYTES, Regions, copy, fault};
use crate::Value;

pub(super) const DFSR: u64 = 0xe000_ed30;
pub(super) const DHCSR: u64 = 0xe000_edf0;
pub(super) const DCRSR: u64 = 0xe000_edf4;
pub(super) const DCRDR: u64 = 0xe000_edf8;

const KEY: u32 = 0xa05f << 16;
pub(super) const C_DEBUGEN: u32 = 1 << 0;
pub(super) const C_HALT: u32 = 1 << 1;
const C_MASKINTS: u32 = 1 << 3;
pub(super) const S_REGRDY: u32 = 1 << 16;
pub(super) const S_HALT: u32 = 1 << 17;
const S_LOCKUP: u32 = 1 << 19;
/// BKPT, DWTTRAP, VCATCH and EXTERNAL. HALTED also reports our own request.
const EVENTS: u32 = 0b11110;

const TIMEOUT: Duration = Duration::from_millis(100);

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
    fn read(memory: &mut dyn Memory) -> Result<Self, SourceError> {
        let mut words = [0; 16];
        for (register, word) in (0..).zip(&mut words) {
            *word = read_core(memory, register)?;
        }
        let [r @ .., sp, lr, pc] = words;
        let xpsr = read_core(memory, 16)?;
        let msp = read_core(memory, 17)?;
        let psp = read_core(memory, 18)?;
        let [primask, basepri, faultmask, control] = read_core(memory, 20)?.to_le_bytes();
        Ok(Self {
            r,
            sp,
            lr,
            pc,
            xpsr,
            msp,
            psp,
            control,
            faultmask,
            basepri,
            primask,
        })
    }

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

/// Bytes copied from one stack, starting at its stack pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackWindow {
    pub address: u32,
    pub bytes: Vec<u8>,
}

/// State copied during a single stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreSnapshot {
    pub stop: Stop,
    /// The core had stopped executing after a fault inside a fault handler.
    pub locked_up: bool,
    pub registers: CoreRegisters,
    pub faults: FaultReport,
    /// The main and process stacks. A stack pointer outside RAM has no window.
    pub stacks: Vec<StackWindow>,
}

impl CoreSnapshot {
    /// An aligned stack word, if the capture covered it.
    #[cfg(feature = "elf")]
    pub(super) fn word(&self, address: u32) -> Option<u32> {
        self.stacks.iter().find_map(|window| {
            let at = address.checked_sub(window.address)? as usize;
            let bytes = window.bytes.get(at..at.checked_add(4)?)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        })
    }
}

fn wait(memory: &mut dyn Memory, bit: u32) -> Result<bool, SourceError> {
    let start = Instant::now();
    loop {
        if memory.read_word(DHCSR)? & bit != 0 {
            return Ok(true);
        }
        if start.elapsed() >= TIMEOUT {
            return Ok(false);
        }
    }
}

fn write(memory: &mut dyn Memory, address: u64, value: u32) -> Result<(), SourceError> {
    memory.write(address, &Value::U32(value))
}

fn read_core(memory: &mut dyn Memory, register: u32) -> Result<u32, SourceError> {
    write(memory, DCRSR, register)?;
    if !wait(memory, S_REGRDY)? {
        return Err(SourceError::Failed(
            "timed out reading a core register".into(),
        ));
    }
    memory.read_word(DCRDR)
}

/// How to undo a halt request.
#[derive(Clone, Copy)]
struct Restore {
    /// DHCSR before the request.
    before: u32,
}

impl Restore {
    /// Whether another debugger had already enabled halting debug. The other
    /// control bits only have a meaning then.
    fn debugged(self) -> bool {
        self.before & C_DEBUGEN != 0
    }

    fn control(self) -> u32 {
        let mask = if self.debugged() {
            self.before & C_MASKINTS
        } else {
            0
        };
        KEY | C_DEBUGEN | mask
    }

    /// Clear the halt first, then restore a disabled C_DEBUGEN.
    fn resume(self, memory: &mut dyn Memory) -> Result<(), SourceError> {
        write(memory, DHCSR, self.control())?;
        if self.debugged() {
            // A breakpoint can stop the core again at once, so S_HALT would
            // prove nothing here.
            return Ok(());
        }
        write(memory, DHCSR, KEY)?;
        if memory.read_word(DHCSR)? & (S_HALT | C_DEBUGEN) != 0 {
            return Err(SourceError::Failed(
                "the core ignored the resume request".into(),
            ));
        }
        Ok(())
    }
}

/// Resumes the core on drop, including during a panic.
struct Held<'d> {
    device: &'d mut dyn MemoryDevice,
    restore: Restore,
    /// Set from just before the halt request until the core runs again.
    armed: bool,
}

impl Held<'_> {
    /// The time is `None` if a debug event stopped the core first.
    fn run<T>(
        &mut self,
        events: u32,
        body: impl FnOnce(&mut dyn Memory) -> Result<T, Error>,
    ) -> Result<(T, Option<Duration>), Error> {
        let mut memory = self.device.open()?;
        let start = Instant::now();
        self.armed = true;
        write(&mut *memory, DHCSR, self.restore.control() | C_HALT)?;
        if !wait(&mut *memory, S_HALT)? {
            return Err(Error::HaltTimeout);
        }
        if self.restore.debugged() && memory.read_word(DFSR)? & EVENTS & !events != 0 {
            self.armed = false;
            return Ok((body(&mut *memory)?, None));
        }
        let value = body(&mut *memory)?;
        self.restore.resume(&mut *memory)?;
        self.armed = false;
        Ok((value, Some(start.elapsed())))
    }

    /// A failed transfer can leave stale state in the interface, so each
    /// attempt opens another one.
    fn release(&mut self) -> Result<(), SourceError> {
        self.armed = false;
        let restore = self.restore;
        let mut attempt = || restore.resume(&mut *self.device.open()?);
        attempt().or_else(|_| attempt())
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.release();
        }
    }
}

/// Run `body` on a stopped core. Returns its value, how the core came to stop
/// and DHCSR from before.
pub(super) fn stopped<T>(
    device: &mut dyn MemoryDevice,
    halt: Halt,
    body: impl FnOnce(&mut dyn Memory) -> Result<T, Error>,
) -> Result<(T, Stop, u32), Error> {
    let mut memory = device.open()?;
    let before = memory.read_word(DHCSR)?;
    if before & S_HALT != 0 {
        return Ok((body(&mut *memory)?, Stop::AlreadyStopped, before));
    }
    if halt == Halt::Never {
        return Err(Error::HaltRequired);
    }
    let events = memory.read_word(DFSR)?;
    drop(memory);
    let mut held = Held {
        device,
        restore: Restore { before },
        armed: false,
    };
    let result = held.run(events, body);
    if held.armed
        && let Err(release) = held.release()
    {
        return Err(Error::NotReleased {
            cause: result.err().map(Box::new),
            release,
        });
    }
    let (value, time) = result?;
    Ok((value, time.map_or(Stop::DebugEvent, Stop::Halted), before))
}

pub(super) fn capture(
    device: &mut dyn MemoryDevice,
    regions: &Regions,
    core: CoreType,
    halt: Halt,
    stack_bytes: usize,
) -> Result<CoreSnapshot, Error> {
    if !(1..=MAX_STACK_BYTES).contains(&stack_bytes) {
        return Err(Error::TooLong(MAX_STACK_BYTES));
    }
    let ((registers, faults, stacks), stop, before) = stopped(device, halt, |memory| {
        let registers = CoreRegisters::read(memory)?;
        let faults = fault::read(memory, core)?;
        let mut stacks = Vec::new();
        for pointer in [registers.msp, registers.psp] {
            let address = u64::from(pointer);
            let Some(end) = Regions::end(&regions.ram, address, 4) else {
                continue;
            };
            let length = stack_bytes.min((end - address) as usize);
            stacks.push(StackWindow {
                address: pointer,
                bytes: copy(memory, address, length)?,
            });
        }
        Ok((registers, faults, stacks))
    })?;
    Ok(CoreSnapshot {
        stop,
        locked_up: before & S_LOCKUP != 0,
        registers,
        faults,
        stacks,
    })
}
