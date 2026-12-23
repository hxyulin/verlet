/// Consecutive events for one reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryBatch<T, S> {
    /// History position of the first event, within this attachment.
    pub position: u64,
    /// Events that left the host history before this reader asked for them.
    /// Other readers may have received them.
    pub missed: u64,
    /// At most the requested number. Empty at the end of the history.
    pub events: Vec<T>,
    /// Whether another read can return more without a new frame arriving.
    pub more: bool,
    /// Source statistics at the last acquisition.
    pub stats: S,
}

impl<T, S> HistoryBatch<T, S> {
    /// The cursor of the next read.
    pub fn next(&self) -> u64 {
        self.position + self.events.len() as u64
    }
}

/// The type of records available through a session's shared history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HistoryKind {
    /// Firmware CAN receive observers, including counter-only sources.
    Can,
}

wire_names!(HistoryKind, Can => "can");

#[cfg(any(feature = "serial", feature = "probe-rs", test))]
pub(crate) mod retained {
    use super::HistoryBatch;
    use std::collections::VecDeque;

    #[derive(Debug)]
    pub(crate) struct History<T, const N: usize> {
        items: VecDeque<T>,
        end: u64,
    }
    impl<T, const N: usize> Default for History<T, N> {
        fn default() -> Self {
            Self {
                items: VecDeque::new(),
                end: 0,
            }
        }
    }
    impl<T: Copy, const N: usize> History<T, N> {
        pub fn first(&self) -> u64 {
            self.end - self.items.len() as u64
        }
        pub fn end(&self) -> u64 {
            self.end
        }
        pub fn push(&mut self, items: &[T]) {
            self.end += items.len() as u64;
            let keep = &items[items.len().saturating_sub(N)..];
            self.items
                .drain(..(self.items.len() + keep.len()).saturating_sub(N));
            self.items.extend(keep);
        }
        pub fn page<S>(
            &self,
            cursor: Option<u64>,
            limit: usize,
            stats: S,
        ) -> Option<HistoryBatch<T, S>> {
            let from = cursor.unwrap_or(self.first());
            if from > self.end() {
                return None;
            }
            let position = from.max(self.first());
            let events: Vec<_> = self
                .items
                .range((position - self.first()) as usize..)
                .take(limit)
                .copied()
                .collect();
            Some(HistoryBatch {
                position,
                missed: position - from,
                more: position + (events.len() as u64) < self.end,
                events,
                stats,
            })
        }
    }
    #[test]
    fn readers_have_independent_positions_and_only_stale_readers_lose_entries() {
        let mut h = History::<_, 3>::default();
        h.push(&[0, 1, 2, 3, 4]);
        let a = h.page(None, 2, ()).unwrap();
        assert_eq!((a.missed, a.next(), a.more), (0, 4, true));
        h.push(&[5, 6]);
        assert_eq!(h.page(Some(0), 2, ()).unwrap().missed, 4);
        assert_eq!(h.page(Some(a.next()), 3, ()).unwrap().events, [4, 5, 6]);
        assert!(h.page(Some(8), 1, ()).is_none());
    }
}
