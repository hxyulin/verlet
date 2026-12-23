//! Cortex-M exception and fault status, read through the memory port.

use probe_rs_target::CoreType;

use super::super::{Memory, SourceError};
use crate::diagnostic::{FaultReport, FaultStatus};

const CPUID: u64 = 0xe000_ed00;
const ICSR: u64 = 0xe000_ed04;
/// SHCSR, CFSR, HFSR, DFSR, MMFAR, BFAR and AFSR are consecutive words.
const STATUS: u64 = 0xe000_ed24;
const CFSR: u64 = 0xe000_ed28;
const DFSR: u64 = 0xe000_ed30;
const CORTEX_M23: u32 = 0xd20;

pub(super) fn read(memory: &mut dyn Memory, core: CoreType) -> Result<FaultReport, SourceError> {
    let cpuid = memory.read_word(CPUID)?;
    let detailed = match core {
        CoreType::Armv6m => false,
        CoreType::Armv8m => cpuid >> 4 & 0xfff != CORTEX_M23,
        _ => true,
    };
    let icsr = memory.read_word(ICSR)?;
    let status = if detailed {
        let mut words = [0; 7];
        memory.read(STATUS, &mut words)?;
        FaultStatus::Detailed {
            words,
            confirmed: memory.read_word(CFSR)?,
        }
    } else {
        FaultStatus::Basic {
            dfsr: memory.read_word(DFSR)?,
        }
    };
    Ok(FaultReport::decode(cpuid, icsr, status))
}
