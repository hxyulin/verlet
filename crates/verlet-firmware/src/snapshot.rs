use core::{
    array,
    sync::atomic::{
        AtomicU32,
        Ordering::{Acquire, Relaxed, Release},
        fence,
    },
};

/// How often a read starts over after a publish landed in the middle of it.
const ATTEMPTS: usize = 4;

/// Several words that one writer replaces together and any context reads as
/// one set.
///
/// The sequence is zero until the first publish, odd while a publish is in
/// progress and even otherwise. Only loads and stores are used, so a target
/// without compare-and-swap can run it and no context ever waits for another.
#[derive(Debug)]
pub(crate) struct Snapshot<const W: usize> {
    sequence: AtomicU32,
    words: [AtomicU32; W],
}

impl<const W: usize> Snapshot<W> {
    pub const fn new() -> Self {
        Self {
            sequence: AtomicU32::new(0),
            words: [const { AtomicU32::new(0) }; W],
        }
    }

    /// Whether any publish has completed.
    pub fn published(&self) -> bool {
        self.sequence.load(Relaxed) != 0
    }

    /// Replaces every word. The caller must be the only writer.
    pub fn publish(&self, words: [u32; W]) {
        let odd = self.sequence.load(Relaxed) | 1;
        self.sequence.store(odd, Relaxed);
        // Keep the payload stores behind the odd sequence.
        fence(Release);
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Relaxed);
        }
        // Zero means unpublished, so the sequence wraps to 2.
        let even = match odd.wrapping_add(1) {
            0 => 2,
            even => even,
        };
        self.sequence.store(even, Release);
    }

    /// The words as the writer left them. Coherent only for the writer.
    pub fn latest(&self) -> [u32; W] {
        array::from_fn(|i| self.words[i].load(Relaxed))
    }

    /// One word, which is always whole.
    pub fn word(&self, index: usize) -> u32 {
        self.words[index].load(Relaxed)
    }

    /// The words of one publish, from any context.
    ///
    /// `None` before the first publish, when this read interrupted a publish,
    /// and when publishes kept landing during each of a few attempts. A read
    /// that interrupted the writer cannot wait for it, so it returns at once.
    pub fn read(&self) -> Option<[u32; W]> {
        for _ in 0..ATTEMPTS {
            let before = self.sequence.load(Acquire);
            if before == 0 || before & 1 == 1 {
                return None;
            }
            let words = self.latest();
            fence(Acquire);
            if self.sequence.load(Relaxed) == before {
                return Some(words);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicBool, thread};

    #[test]
    fn a_read_returns_the_last_publish_or_nothing() {
        let slot = Snapshot::<3>::new();
        assert!(!slot.published());
        assert_eq!(slot.read(), None);

        slot.publish([1, 2, 3]);
        assert!(slot.published());
        assert_eq!(slot.read(), Some([1, 2, 3]));
        slot.publish([4, 5, 6]);
        assert_eq!(slot.read(), Some([4, 5, 6]));
        assert_eq!((slot.word(1), slot.latest()), (5, [4, 5, 6]));
    }

    #[test]
    fn a_read_during_a_publish_returns_nothing() {
        let slot = Snapshot::<2>::new();
        slot.publish([7, 7]);
        // The state after the writer's first store.
        slot.sequence.store(3, Relaxed);
        slot.words[0].store(8, Relaxed);
        assert_eq!(slot.read(), None);
        slot.publish([8, 8]);
        assert_eq!(slot.read(), Some([8, 8]));
        assert_eq!(slot.sequence.load(Relaxed), 4);
    }

    #[test]
    fn the_sequence_wraps_past_zero() {
        let slot = Snapshot::<1>::new();
        slot.sequence.store(u32::MAX - 1, Relaxed);
        slot.publish([9]);
        assert_eq!(slot.sequence.load(Relaxed), 2);
        assert!(slot.published());
        assert_eq!(slot.read(), Some([9]));
    }

    #[test]
    fn a_concurrent_reader_never_sees_words_from_two_publishes() {
        let slot = Snapshot::<4>::new();
        let (done, seen) = (AtomicBool::new(false), AtomicU32::new(0));
        // Start just below the wrap so the run crosses it.
        slot.sequence.store(u32::MAX - 20_001, Relaxed);
        slot.publish([0; 4]);
        let mut value = 0;
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut last = 0;
                while !done.load(Relaxed) {
                    let Some(words) = slot.read() else { continue };
                    assert!(words.iter().all(|&word| word == words[0]), "{words:?}");
                    assert!(words[0] >= last, "a read went back in time");
                    last = words[0];
                    seen.fetch_add(1, Relaxed);
                }
            });
            while value < 100_000 || seen.load(Relaxed) < 10_000 {
                value += 1;
                slot.publish([value; 4]);
            }
            done.store(true, Relaxed);
        });
        assert_eq!(slot.read(), Some([value; 4]));
    }
}
