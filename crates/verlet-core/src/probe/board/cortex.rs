//! Cortex-M execution control through a memory port, without a debug session.
//!
//! A probe-rs session would halt the core and clear breakpoints on open and
//! close, and on many chips it would release a halted core on close.

use std::thread::sleep;
use std::time::{Duration, Instant};

use probe_rs::CoreType;
use probe_rs::architecture::arm::{
    ArmError, memory::ArmMemoryInterface, sequences::ArmDebugSequence,
};

use super::{Action, BoardError, CoreState, FlashPlan, chain};

pub(super) const HALT_TIMEOUT: Duration = Duration::from_millis(500);
/// Give new firmware time to lock up on a missing image or a bad vector table.
const SETTLE: Duration = Duration::from_millis(20);

pub(super) const DHCSR: u64 = 0xE000_EDF0;
pub(super) const DCRSR: u64 = 0xE000_EDF4;
pub(super) const DCRDR: u64 = 0xE000_EDF8;
pub(super) const DEMCR: u64 = 0xE000_EDFC;
pub(super) const FP_CTRL: u64 = 0xE000_2000;

pub(super) const KEY: u32 = 0xA05F << 16;
pub(super) const C_DEBUGEN: u32 = 1;
pub(super) const C_HALT: u32 = 1 << 1;
pub(super) const S_REGRDY: u32 = 1 << 16;
pub(super) const S_HALT: u32 = 1 << 17;
pub(super) const S_LOCKUP: u32 = 1 << 19;
/// `FP_CTRL.KEY` with `ENABLE` clear.
pub(super) const FP_DISABLE: u32 = 1 << 1;
const PC: u32 = 15;

/// Large enough to be quick, small enough for one bounded probe transfer.
const VERIFY_WORDS: usize = 256;

type Port<'a> = &'a mut dyn ArmMemoryInterface;

pub(super) fn control(
    memory: Port<'_>,
    sequence: &dyn ArmDebugSequence,
    core: CoreType,
    action: Action,
) -> Result<CoreState, BoardError> {
    // Nothing has been sent yet, so this failure leaves the core as it was.
    let status = memory
        .read_word_32(DHCSR)
        .map_err(|e| BoardError::Access(chain(&e)))?;
    let result = match action {
        Action::Run if status & S_HALT == 0 => running(memory),
        Action::Run => release(memory).and_then(|()| {
            sleep(SETTLE);
            running(memory)
        }),
        Action::Reset => reset(memory, sequence, core),
        Action::ResetAndHalt => reset_and_halt(memory, sequence, core, status),
    };
    result.map_err(|reason| BoardError::State { action, reason })
}

fn text(error: ArmError) -> String {
    chain(&error)
}

fn write(memory: Port<'_>, address: u64, value: u32) -> Result<(), String> {
    memory
        .write_word_32(address, value)
        .and_then(|()| memory.flush())
        .map_err(text)
}

/// Leave debug state. An armed comparator would raise a fault once halting
/// debug is off, so disable the breakpoint unit first.
fn release(memory: Port<'_>) -> Result<(), String> {
    write(memory, FP_CTRL, FP_DISABLE)?;
    unmask(memory)?;
    write(memory, DHCSR, KEY)
}

/// Clear C_MASKINTS, which may only change while C_HALT stays set.
fn unmask(memory: Port<'_>) -> Result<(), String> {
    if memory.read_word_32(DHCSR).map_err(text)? & S_HALT != 0 {
        write(memory, DHCSR, KEY | C_DEBUGEN | C_HALT)?;
    }
    Ok(())
}

fn running(memory: Port<'_>) -> Result<CoreState, String> {
    let status = memory.read_word_32(DHCSR).map_err(text)?;
    if status & S_LOCKUP != 0 {
        return Err("the core locked up. Flash may hold no valid firmware".into());
    }
    if status & S_HALT != 0 {
        return Err("the core is still halted".into());
    }
    Ok(CoreState {
        halted: false,
        pc: None,
    })
}

fn reset(
    memory: Port<'_>,
    sequence: &dyn ArmDebugSequence,
    core: CoreType,
) -> Result<CoreState, String> {
    // A catch left by another debugger would hold the core at its vector.
    sequence
        .reset_catch_clear(memory, core, None)
        .map_err(text)?;
    write(memory, FP_CTRL, FP_DISABLE)?;
    unmask(memory)?;
    sequence.reset_system(memory, core, None).map_err(text)?;
    release(memory)?;
    sleep(SETTLE);
    running(memory)
}

fn reset_and_halt(
    memory: Port<'_>,
    sequence: &dyn ArmDebugSequence,
    core: CoreType,
    status: u32,
) -> Result<CoreState, String> {
    // The catch needs halting debug. Do not resume a core that is halted now.
    let hold = if status & S_HALT != 0 { C_HALT } else { 0 };
    write(memory, DHCSR, KEY | C_DEBUGEN | hold)?;
    let caught = sequence
        .reset_catch_set(memory, core, None)
        .and_then(|()| sequence.reset_system(memory, core, None))
        .map_err(text)
        .and_then(|()| wait_halted(memory));
    // A catch left behind would stop every later reset.
    let cleared = sequence.reset_catch_clear(memory, core, None).map_err(text);
    if let Err(reason) = caught {
        let stopped =
            write(memory, DHCSR, KEY | C_DEBUGEN | C_HALT).and_then(|()| wait_halted(memory));
        return Err(match stopped {
            Ok(()) => format!("{reason}. The core ran past its reset vector and is now halted"),
            Err(_) => format!("{reason}. The core may be running"),
        });
    }
    cleared?;
    Ok(CoreState {
        halted: true,
        pc: Some(program_counter(memory)?),
    })
}

fn wait_halted(memory: Port<'_>) -> Result<(), String> {
    wait(memory, S_HALT, "the core did not halt")
}

fn wait(memory: Port<'_>, bit: u32, message: &str) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if memory.read_word_32(DHCSR).map_err(text)? & bit != 0 {
            return Ok(());
        }
        if start.elapsed() >= HALT_TIMEOUT {
            return Err(message.into());
        }
        sleep(Duration::from_millis(1));
    }
}

fn program_counter(memory: Port<'_>) -> Result<u32, String> {
    write(memory, DCRSR, PC)?;
    wait(memory, S_REGRDY, "the core did not return its registers")?;
    memory.read_word_32(DCRDR).map_err(text)
}

pub(super) fn verify(memory: Port<'_>, plan: &FlashPlan) -> Result<u64, BoardError> {
    compare(plan, |address, words| {
        memory
            .read_32(address, words)
            .map_err(|e| BoardError::Access(format!("reading {address:#010x}: {}", chain(&e))))
    })
}

pub(super) fn compare(
    plan: &FlashPlan,
    mut read: impl FnMut(u64, &mut [u32]) -> Result<(), BoardError>,
) -> Result<u64, BoardError> {
    let mut words = [0; VERIFY_WORDS];
    for (start, bytes) in plan.data() {
        let end = start + bytes.len() as u64;
        let mut address = start & !3;
        while address < end {
            let count = ((end - address).div_ceil(4) as usize).min(VERIFY_WORDS);
            read(address, &mut words[..count])?;
            let found = words[..count].iter().flat_map(|word| word.to_le_bytes());
            for (at, found) in (address..).zip(found) {
                // The first and last words can hold bytes outside the image.
                let Some(index) = at.checked_sub(*start) else {
                    continue;
                };
                let Some(&expected) = bytes.get(index as usize) else {
                    break;
                };
                if found != expected {
                    return Err(BoardError::Mismatch {
                        address: at,
                        expected,
                        found,
                    });
                }
            }
            address += count as u64 * 4;
        }
    }
    Ok(plan.image_bytes())
}
