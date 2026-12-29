//! A captured Cortex-M fault with writable flash. No instruction emulation.
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use probe_rs::config::Target;

use super::cortex::{self, C_DEBUGEN, C_HALT, DCRDR, DCRSR, DHCSR, KEY, S_HALT, S_REGRDY};
use super::{
    Action, Board, BoardError, BoardId, CoreState, FlashPhase, FlashPlan, FlashProgress, Link,
    Programmed,
};
use crate::probe::{
    Memory, MemoryDevice,
    inspection::{self, Inspector, RegisterWidth},
};
use crate::{Error, SourceError, Value};

const FLASH: u64 = 0x0800_0000;
const TOP: u32 = 0x2400_1000;
const RAM: Range<u64> = 0x2000_0000..0x4000_0000;
const THUMB: u32 = 1 << 24;

/// Clones share one board. Only one operation or inspector may hold it at a time.
#[derive(Clone)]
pub struct MockBoard(Arc<Mutex<Option<State>>>);

impl std::fmt::Debug for MockBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockBoard")
            .field("chip", &Self::CHIP)
            .finish_non_exhaustive()
    }
}

impl MockBoard {
    pub const CHIP: &str = "STM32H723VG";
    /// ELF matching the initial exception frame, including DWARF.
    pub const ELF: &'static [u8] = include_bytes!("../../../tests/fixtures/elf/unwind/unwind.elf");

    /// Start inside HardFault, after a division by zero in the bundled firmware.
    ///
    /// # Errors
    /// Reports an incompatible chip definition or firmware image.
    pub fn new() -> Result<Self, BoardError> {
        let board = Board::new(Self::CHIP)?;
        let state = State::fresh(&board.plan(Self::ELF)?)?;
        Ok(Self(Arc::new(Mutex::new(Some(state)))))
    }

    fn take(&self) -> Option<Lease> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(Lease {
            board: self.clone(),
            state,
        })
    }

    pub(super) fn reserve(&self, chip: &str) -> Result<Lease, BoardError> {
        if chip != Self::CHIP {
            return Err(BoardError::Unsupported(format!(
                "mock board requires {}",
                Self::CHIP
            )));
        }
        self.take().ok_or(BoardError::Busy { holder: None })
    }

    pub(super) fn inspect(&self, chip: &str) -> Result<Inspector, inspection::Error> {
        if !chip.eq_ignore_ascii_case(Self::CHIP) {
            return Err(Error::InvalidMetadata("mock board chip").into());
        }
        Inspector::simulated(Self::CHIP, self.take().ok_or(Error::ProbeBusy)?)
    }
}

/// One simulated board: its flash, sparse memory and debug registers.
#[derive(Default)]
pub(crate) struct State {
    flash: Vec<u8>,
    words: HashMap<u64, u32>,
    registers: [u32; 21],
    control: u32,
}

impl State {
    fn fresh(plan: &FlashPlan) -> Result<Self, BoardError> {
        let mut state = Self {
            flash: vec![0xff; 1024 * 1024],
            ..Self::default()
        };
        state.load(plan)?;
        state.fault();
        Ok(state)
    }

    /// The board behind a simulated probe. Only [`MockBoard::CHIP`] has
    /// firmware. Another chip has zeroed memory and an idle core. A debug
    /// attachment leaves halting debug enabled.
    pub(crate) fn new(chip: &Target, debug: bool) -> Self {
        let mut state = if chip.name == MockBoard::CHIP {
            FlashPlan::new(chip, MockBoard::ELF)
                .and_then(|plan| Self::fresh(&plan))
                .unwrap_or_default()
        } else {
            Self::default()
        };
        if debug {
            state.control = C_DEBUGEN;
        }
        state
    }

    /// Seed RAM with address and word pairs.
    pub(crate) fn seed(&mut self, words: Vec<(u64, u32)>) {
        self.words.extend(words);
    }

    pub(crate) fn fill(&self, address: u64, words: &mut [u32]) {
        for (at, word) in (address..).step_by(4).zip(words) {
            *word = self.word(at);
        }
    }

    pub(crate) fn narrow(&self, address: u64, width: RegisterWidth) -> u32 {
        let shift = (address & 3) * 8;
        (self.word(address & !3) >> shift) & (u32::MAX >> (32 - width.bytes() * 8))
    }

    /// One scalar store of 1, 2 or 4 bytes.
    pub(crate) fn store(&mut self, address: u64, bits: u32, width: u64) -> Result<(), SourceError> {
        if matches!(address, DHCSR | DCRSR) {
            return self.debug(address, bits);
        }
        let word = self.words.entry(address & !3).or_default();
        let shift = (address % 4) * 8;
        let mask = u32::MAX >> (32 - width * 8);
        *word = (*word & !(mask << shift)) | (bits << shift);
        Ok(())
    }

    fn debug(&mut self, address: u64, bits: u32) -> Result<(), SourceError> {
        match address {
            DHCSR if bits & 0xffff_0000 == KEY => {
                self.control = bits & 0xffff;
                Ok(())
            }
            DCRSR if self.control & C_HALT != 0 && (bits as usize) < self.registers.len() => {
                self.words.insert(DCRDR, self.registers[bits as usize]);
                Ok(())
            }
            _ => Err(SourceError::Failed("unsupported mock debug write".into())),
        }
    }

    pub(crate) fn execute(&mut self, action: Action) -> CoreState {
        if action != Action::Run {
            // A system reset clears registers and keeps RAM.
            self.words.retain(|address, _| RAM.contains(address));
            self.registers.fill(0);
            let sp = self.word(FLASH);
            let pc = self.word(FLASH + 4) & !1;
            self.registers[13..18].copy_from_slice(&[sp, 0xffff_ffff, pc, THUMB, sp]);
        }
        let halted = action == Action::ResetAndHalt;
        self.control = if halted { C_DEBUGEN | C_HALT } else { 0 };
        CoreState {
            halted,
            pc: halted.then_some(self.registers[15]),
        }
    }

    // Addresses in unwind.c. HardFault called record, interrupting divide
    // inside control. Both the unwinder and RAM reads see this same frame.
    fn fault(&mut self) {
        let sp = TOP - 56;
        self.registers[0] = 3;
        self.registers[13..18].copy_from_slice(&[sp, 0x0800_0095, 0x0800_0088, THUMB | 3, sp]);
        self.words.extend([
            (0xe000_ed04, 3),       // ICSR
            (0xe000_ed28, 1 << 25), // DIVBYZERO
            (0xe000_ed2c, 1 << 30), // FORCED
            (0x4001_1000, 0xd),     // USART1.CR1: enabled, RX and TX
            (u64::from(TOP - 4), 0x0800_007b),
        ]);
        for (address, word) in (u64::from(sp + 4)..).step_by(4).zip([
            0xffff_fff9,
            42,
            0,
            2,
            3,
            12,
            0x0800_004f,
            0x0800_0036,
            THUMB,
        ]) {
            self.words.insert(address, word);
        }
    }

    fn word(&self, address: u64) -> u32 {
        match address {
            DHCSR => {
                self.control
                    | S_REGRDY
                    | if self.control & C_HALT != 0 {
                        S_HALT
                    } else {
                        0
                    }
            }
            0xe000_ed00 => 0x411f_c271, // Cortex-M7
            // Factory ID of an STM32H72x, "VERLET MOCK" in ASCII.
            0x1ff1_e800 => 0x5645_524c,
            0x1ff1_e804 => 0x4554_204d,
            0x1ff1_e808 => 0x4f43_4b00,
            _ => {
                if let Some(offset) = address.checked_sub(FLASH)
                    && let Some(bytes) = self.flash.get(offset as usize..)
                    && let Some(word) = bytes.first_chunk::<4>()
                {
                    return u32::from_le_bytes(*word);
                }
                self.words.get(&address).copied().unwrap_or_default()
            }
        }
    }

    fn flash_range(&mut self, address: u64, len: usize) -> Result<&mut [u8], BoardError> {
        address
            .checked_sub(FLASH)
            .and_then(|i| self.flash.get_mut(i as usize..))
            .and_then(|tail| tail.get_mut(..len))
            .ok_or_else(|| BoardError::Image("outside mock flash".into()))
    }

    fn load(&mut self, plan: &FlashPlan) -> Result<(), BoardError> {
        for (address, bytes) in plan.data() {
            self.flash_range(*address, bytes.len())?
                .copy_from_slice(bytes);
        }
        Ok(())
    }
}

pub(super) struct Lease {
    board: MockBoard,
    state: State,
}

impl Drop for Lease {
    fn drop(&mut self) {
        *self.board.0.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(std::mem::take(&mut self.state));
    }
}

impl std::ops::Deref for Lease {
    type Target = State;

    fn deref(&self) -> &State {
        &self.state
    }
}

impl std::ops::DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.state
    }
}

impl State {
    pub(super) fn verify(&self, plan: &FlashPlan) -> Result<u64, BoardError> {
        cortex::compare(plan, |address, words| {
            self.fill(address, words);
            Ok(())
        })
    }
}

impl Link for State {
    fn identify(&mut self, chip: &str) -> Result<BoardId, BoardError> {
        let mut words = [0; 3];
        self.fill(BoardId::address(chip)?, &mut words);
        BoardId::read(words)
    }

    fn program(
        &mut self,
        plan: &FlashPlan,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<Programmed, BoardError> {
        let mut complete = |phase, total| {
            progress(FlashProgress {
                phase,
                done: total,
                total,
            })
        };
        self.control = C_DEBUGEN | C_HALT;
        for sector in plan.sectors() {
            self.flash_range(sector.address, sector.size as usize)?
                .fill(0xff);
        }
        complete(FlashPhase::Erase, plan.erased_bytes());
        self.load(plan)?;
        complete(FlashPhase::Program, plan.image_bytes());
        self.verify(plan)?;
        complete(FlashPhase::Verify, plan.image_bytes());
        Ok(Programmed {
            failure: None,
            held: true,
        })
    }

    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        Ok(self.execute(action))
    }
}

struct Port<'a>(&'a mut State);

impl MemoryDevice for State {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        Ok(Box::new(Port(self)))
    }

    fn control(&mut self, action: Action) -> Result<CoreState, BoardError> {
        Ok(self.execute(action))
    }

    fn simulated(&mut self) -> Option<&mut State> {
        Some(self)
    }
}

impl MemoryDevice for Lease {
    fn open(&mut self) -> Result<Box<dyn Memory + '_>, SourceError> {
        self.state.open()
    }
}

impl Memory for Port<'_> {
    fn read(&mut self, address: u64, words: &mut [u32]) -> Result<(), SourceError> {
        self.0.fill(address, words);
        Ok(())
    }

    fn read_narrow(&mut self, address: u64, width: RegisterWidth) -> Result<u32, SourceError> {
        Ok(self.0.narrow(address, width))
    }

    fn write(&mut self, address: u64, value: &Value) -> Result<(), SourceError> {
        match *value {
            Value::U32(bits) => self.0.debug(address, bits),
            _ => Err(SourceError::Failed("unsupported mock debug write".into())),
        }
    }
}
