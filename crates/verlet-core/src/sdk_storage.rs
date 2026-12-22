//! Check layout relationships both after ELF resolution and after transport.
use crate::{Identity, MemoryRead};
use verlet_firmware::swd::wire;

#[derive(Default)]
pub(crate) struct Storage {
    owned: Vec<(u64, u64)>,
    direct: Vec<(u64, u64)>,
}

impl Storage {
    pub fn identity(&mut self, id: Identity) {
        self.owned
            .push((id.address, (wire::IDENTITY_WORDS * 4) as u64));
    }

    pub fn mailbox(&mut self, base: u64, verified: bool) {
        let words = if verified {
            wire::WORDS_V2
        } else {
            wire::WORDS
        };
        self.owned.push((base, (words * 4) as u64));
    }

    pub fn signal(&mut self, read: &MemoryRead, parameter: bool, direct: bool) {
        let ranges = if direct {
            &mut self.direct
        } else {
            &mut self.owned
        };
        ranges.push((read.address, if parameter { 12 } else { read.ty.width() }));
    }

    pub fn valid(mut self) -> bool {
        for &(base, size) in self.owned.iter().chain(&self.direct) {
            if base > (1u64 << 32) - size {
                return false;
            }
        }
        self.owned.sort_unstable();
        if self.owned.windows(2).any(|p| p[0].0 + p[0].1 > p[1].0) {
            return false;
        }
        // Direct aliases can overlap each other but never SDK-owned storage.
        self.direct.into_iter().all(|(start, size)| {
            let i = self.owned.partition_point(|&(base, _)| base < start + size);
            i == 0 || self.owned[i - 1].0 + self.owned[i - 1].1 <= start
        })
    }
}
