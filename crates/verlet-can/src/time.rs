//! Extends an adapter's wrapping 32-bit microsecond counter to 64 bits.

/// Unwraps a 32-bit microsecond counter from the order of its readings.
///
/// The counter wraps every 2^32 µs, about 71.6 minutes. Each reading is
/// placed within 2^31 µs of the latest one, so a reading may arrive up to
/// 35.8 minutes late or early and still land on the right lap. A quiet bus
/// needs a [`sync`](Self::sync) at least that often. Without one, a longer
/// pause loses whole laps and nothing can detect it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unwrapper {
    /// The latest time seen, or `None` before the first reading.
    latest: Option<u64>,
}

impl Unwrapper {
    /// An unwrapper whose first reading starts lap zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// The 64-bit time of a frame's counter reading.
    pub fn unwrap(&mut self, raw: u32) -> u64 {
        let Some(latest) = self.latest else {
            self.latest = Some(raw.into());
            return raw.into();
        };
        let ahead = raw.wrapping_sub(latest as u32);
        if ahead < 1 << 31 {
            let time = latest + u64::from(ahead);
            self.latest = Some(time);
            time
        } else {
            // An older reading that arrived out of order. Time does not move back.
            latest.saturating_sub(u64::from(ahead.wrapping_neg()))
        }
    }

    /// Feeds a periodic reading of the adapter's counter, so that a quiet
    /// bus does not hide a wrap.
    pub fn sync(&mut self, raw: u32) {
        self.unwrap(raw);
    }
}
