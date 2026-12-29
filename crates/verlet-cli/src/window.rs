//! Flow control for a viewer that reports how many messages it has processed.

use std::collections::VecDeque;

use verlet_daemon::relay;

/// Messages one viewer may leave unacknowledged.
pub(super) const MAX_UNACKED: usize = 32;
/// Their total size. One larger message may still go out alone.
pub(super) const MAX_OUTSTANDING: usize = relay::MAX_MESSAGE;

/// The binary messages sent to one viewer and not yet acknowledged.
#[derive(Debug, Default)]
pub(super) struct Window {
    sent: u64,
    acknowledged: u64,
    /// One entry per unacknowledged message, oldest first.
    sizes: VecDeque<usize>,
    bytes: usize,
}

impl Window {
    pub(super) fn has_room(&self, length: usize) -> bool {
        self.sizes.len() < MAX_UNACKED
            && (self.sizes.is_empty() || self.bytes + length <= MAX_OUTSTANDING)
    }

    pub(super) fn record(&mut self, length: usize) {
        self.sent += 1;
        self.sizes.push_back(length);
        self.bytes += length;
    }

    /// Whether the count advanced. `None` for a count that decreases or
    /// exceeds the number sent.
    pub(super) fn acknowledge(&mut self, count: u64) -> Option<bool> {
        if count < self.acknowledged || count > self.sent {
            return None;
        }
        let advanced = count > self.acknowledged;
        while self.acknowledged < count {
            self.bytes -= self.sizes.pop_front().expect("one size per message");
            self.acknowledged += 1;
        }
        Some(advanced)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_counts_messages_and_bytes() {
        let mut window = Window::default();
        for _ in 0..MAX_UNACKED {
            assert!(window.has_room(1));
            window.record(1);
        }
        assert!(!window.has_room(0));
        assert_eq!(window.acknowledge(MAX_UNACKED as u64 + 1), None);
        assert_eq!(window.acknowledge(2), Some(true));
        assert_eq!(window.acknowledge(2), Some(false));
        assert_eq!(window.acknowledge(1), None);
        assert!(window.has_room(1));
        assert_eq!(window.acknowledge(MAX_UNACKED as u64), Some(true));
        assert_eq!((window.bytes, window.sizes.len()), (0, 0));

        // A message of the largest size goes out alone.
        assert!(window.has_room(MAX_OUTSTANDING));
        window.record(MAX_OUTSTANDING);
        assert!(!window.has_room(1));
        window.acknowledge(MAX_UNACKED as u64 + 1).unwrap();
        window.record(MAX_OUTSTANDING - 1);
        assert!(window.has_room(1));
        assert!(!window.has_room(2));
    }
}
