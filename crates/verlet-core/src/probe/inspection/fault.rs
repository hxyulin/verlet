//! Cortex-M exception and fault status, read through the memory port.

use probe_rs_target::CoreType;

use super::super::{Memory, SourceError};

const CPUID: u64 = 0xe000_ed00;
const ICSR: u64 = 0xe000_ed04;
/// SHCSR, CFSR, HFSR, DFSR, MMFAR, BFAR and AFSR are consecutive words.
const STATUS: u64 = 0xe000_ed24;
const CFSR: u64 = 0xe000_ed28;
const DFSR: u64 = 0xe000_ed30;
const CORTEX_M23: u32 = 0xd20;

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
    pub(super) fn new(status: u32) -> Option<Self> {
        let number = (status & 0x1ff) as u16;
        (number != 0).then_some(Self(number))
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

pub(super) fn read(memory: &mut dyn Memory, core: CoreType) -> Result<FaultReport, SourceError> {
    let cpuid = memory.read_word(CPUID)?;
    let detailed = match core {
        CoreType::Armv6m => false,
        CoreType::Armv8m => cpuid >> 4 & 0xfff != CORTEX_M23,
        _ => true,
    };
    let icsr = memory.read_word(ICSR)?;
    let mut registers = vec![
        RawRegister {
            name: "CPUID",
            address: CPUID,
            value: cpuid,
        },
        RawRegister {
            name: "ICSR",
            address: ICSR,
            value: icsr,
        },
    ];
    let mut report = FaultReport {
        active: Exception::new(icsr),
        causes: Vec::new(),
        memory_address: None,
        bus_address: None,
        detailed,
        registers: Vec::new(),
    };
    if detailed {
        let mut words = [0; 7];
        memory.read(STATUS, &mut words)?;
        let names = ["SHCSR", "CFSR", "HFSR", "DFSR", "MMFAR", "BFAR", "AFSR"];
        for (i, (name, value)) in names.into_iter().zip(words).enumerate() {
            registers.push(RawRegister {
                name,
                address: STATUS + 4 * i as u64,
                value,
            });
        }
        let [_, cfsr, hfsr, _, mmfar, bfar, _] = words;
        // A running handler can clear the status while we read the addresses.
        let valid = cfsr & memory.read_word(CFSR)?;
        report.memory_address = (valid & MMARVALID != 0).then_some(mmfar);
        report.bus_address = (valid & BFARVALID != 0).then_some(bfar);
        report.causes = causes("CFSR", cfsr, CFSR_BITS)
            .chain(causes("HFSR", hfsr, HFSR_BITS))
            .collect();
    } else {
        registers.push(RawRegister {
            name: "DFSR",
            address: DFSR,
            value: memory.read_word(DFSR)?,
        });
    }
    report.registers = registers;
    Ok(report)
}
