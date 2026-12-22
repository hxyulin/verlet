//! Per-reader frame selection. It never affects other readers.
use crate::{Body, CanId, IdMask};

/// The direction of a frame relative to the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Received from another node.
    Rx,
    /// Sent by this adapter.
    Tx,
}

/// The frame formats a filter can select.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// Classic data and remote frames.
    Classic,
    /// FD frames.
    Fd,
}

/// Selects the frames one reader receives. Loss, state and bus error
/// events always pass, so a filtered reader still learns about gaps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    ids: Vec<IdMask>,
    direction: Option<Direction>,
    format: Option<Format>,
}

impl Filter {
    /// The most identifier patterns one filter holds.
    pub const MAX_IDS: usize = 64;

    /// Every frame.
    pub fn all() -> Self {
        Self::default()
    }

    /// Frames whose identifier has the width of `id` and equals it in
    /// every bit that `mask` sets.
    pub fn id_mask(id: CanId, mask: u32) -> Self {
        Self {
            ids: vec![IdMask { id, mask }],
            ..Self::default()
        }
    }

    /// Also passes frames that match another pattern. Returns `None` once
    /// the filter holds [`MAX_IDS`](Self::MAX_IDS) patterns.
    pub fn or_id_mask(mut self, id: CanId, mask: u32) -> Option<Self> {
        if self.ids.len() == Self::MAX_IDS {
            return None;
        }
        self.ids.push(IdMask { id, mask });
        Some(self)
    }

    /// Only frames in one direction.
    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = Some(direction);
        self
    }

    /// Only frames of one format.
    pub fn format(mut self, format: Format) -> Self {
        self.format = Some(format);
        self
    }

    /// Whether a reader with this filter receives the event.
    pub fn accepts(&self, body: &Body) -> bool {
        let (frame, direction) = match body {
            Body::Rx(frame) => (frame, Direction::Rx),
            Body::TxEcho(frame) => (frame, Direction::Tx),
            Body::Dropped { .. } | Body::State(_) | Body::BusError(_) => return true,
        };
        let format = if frame.is_fd() {
            Format::Fd
        } else {
            Format::Classic
        };
        self.direction.is_none_or(|d| d == direction)
            && self.format.is_none_or(|f| f == format)
            && (self.ids.is_empty() || self.ids.iter().any(|p| p.matches(frame.id())))
    }
}
