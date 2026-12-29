//! The factory ID of one physical chip. A probe selector, a chip name and the
//! installed firmware all fit more than one board. This does not.

use std::fmt;
use std::str::FromStr;

use super::BoardError;

/// The 96-bit unique ID that ST programs into each STM32. Never blank.
///
/// It prints as 24 hexadecimal digits, the word at the lowest address first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoardId([u32; 3]);

impl BoardId {
    /// Returns `None` for words that an unprogrammed or absent ID reads as.
    pub fn from_words(words: [u32; 3]) -> Option<Self> {
        let blank = words == [0; 3] || words == [u32::MAX; 3];
        (!blank).then_some(Self(words))
    }

    /// Where a chip keeps its ID, from the register blocks of stm32-metapac 21.
    ///
    /// STM32L0 and STM32L1 are missing because their three words are not
    /// contiguous.
    #[cfg_attr(not(feature = "probe-rs"), allow(dead_code))]
    pub(crate) fn address(chip: &str) -> Result<u64, BoardError> {
        let name = chip.to_ascii_uppercase();
        let family = name.strip_prefix("STM32").unwrap_or_default();
        let starts = |prefixes: &[&str]| prefixes.iter().any(|p| family.starts_with(p));
        Ok(if starts(&["F0", "F3"]) {
            0x1fff_f7ac
        } else if starts(&["F1"]) {
            0x1fff_f7e8
        } else if starts(&["F2", "F4"]) {
            0x1fff_7a10
        } else if starts(&["F72", "F73"]) {
            0x1ff0_7a10
        } else if starts(&["F74", "F75", "F76", "F77"]) {
            0x1ff0_f420
        } else if starts(&["G0", "G4", "L4", "WB1", "WB3", "WB5", "WL5", "WLE"]) {
            0x1fff_7590
        } else if starts(&["H72", "H73", "H74", "H75"]) {
            0x1ff1_e800
        } else if starts(&["H5", "H7A", "H7B", "H7R", "H7S"]) {
            0x08ff_f800
        } else if starts(&["L5"]) {
            0x0bfa_0590
        } else if starts(&["U3", "U5", "WBA6"]) {
            0x0bfa_0700
        } else if starts(&["WBA5"]) {
            0x0bf9_0700
        } else if starts(&["C0"]) {
            0x1fff_7550
        } else if starts(&["U03"]) {
            0x1fff_3e50
        } else if starts(&["U07", "U08"]) {
            0x1fff_6e50
        } else {
            return Err(BoardError::Unidentified(format!(
                "Verlet does not know where {chip} keeps a factory ID"
            )));
        })
    }

    #[cfg_attr(not(feature = "probe-rs"), allow(dead_code))]
    pub(crate) fn read(words: [u32; 3]) -> Result<Self, BoardError> {
        Self::from_words(words)
            .ok_or_else(|| BoardError::Unidentified("its factory ID reads as blank".into()))
    }

    /// Accept only this board.
    ///
    /// # Errors
    /// Returns [`BoardError::WrongBoard`] for any other.
    pub fn check(self, found: Self) -> Result<(), BoardError> {
        if self == found {
            return Ok(());
        }
        Err(BoardError::WrongBoard {
            expected: self,
            found,
        })
    }
}

impl fmt::Display for BoardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|word| write!(f, "{word:08x}"))
    }
}

/// The text is not the ID of a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidBoardId;

impl fmt::Display for InvalidBoardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a board ID has 24 hexadecimal digits and is not blank")
    }
}

impl std::error::Error for InvalidBoardId {}

impl FromStr for BoardId {
    type Err = InvalidBoardId;

    fn from_str(text: &str) -> Result<Self, InvalidBoardId> {
        if text.len() != 24 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(InvalidBoardId);
        }
        let word = |at| u32::from_str_radix(&text[at..at + 8], 16).map_err(|_| InvalidBoardId);
        Self::from_words([word(0)?, word(8)?, word(16)?]).ok_or(InvalidBoardId)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_survives_its_text_and_is_never_blank() {
        let id = BoardId::from_words([0x0029_003a, 0x3234_510b, 0x3336_3832]).unwrap();
        assert_eq!(id.to_string(), "0029003a3234510b33363832");
        assert_eq!("0029003A3234510B33363832".parse(), Ok(id));
        for text in [
            "",
            "0029003a",
            "+029003a3234510b33363832",
            "0029003a3234510b3336383é",
            "000000000000000000000000",
            "ffffffffffffffffffffffff",
        ] {
            assert_eq!(text.parse::<BoardId>(), Err(InvalidBoardId), "{text}");
        }
    }

    #[test]
    fn only_listed_families_have_an_address() {
        for (chip, address) in [
            ("STM32F103C8", 0x1fff_f7e8),
            ("STM32F407VG", 0x1fff_7a10),
            ("STM32F722RE", 0x1ff0_7a10),
            ("STM32F767ZI", 0x1ff0_f420),
            ("STM32G431CB", 0x1fff_7590),
            ("stm32h723vg", 0x1ff1_e800),
            ("STM32H7A3ZI", 0x08ff_f800),
            ("STM32WBA52CG", 0x0bf9_0700),
            ("STM32U031R8", 0x1fff_3e50),
        ] {
            assert_eq!(BoardId::address(chip), Ok(address), "{chip}");
        }
        for chip in ["STM32L152RE", "STM32L053R8", "nRF52840_xxAA", "GD32F407VG"] {
            let error = BoardId::address(chip).unwrap_err();
            assert_eq!(error.code(), "board_unidentified", "{chip}");
        }
    }
}
