//! One numbered challenge, optionally followed by the 18 classic length/ID pairs.
pub const ID: u16 = 0x5a1;

#[derive(Default)]
pub struct Runs {
    last: u32,
    run: u32,
    next: u8,
    end: u8,
}

impl Runs {
    // The SWD parameter is an f32. Never round a request into a different run.
    pub fn arm(&mut self, value: f32, sweep: bool) -> bool {
        let id = value as u32;
        if id <= self.last || id > 0xff_ffff || id as f32 != value {
            return false;
        }
        // Consume even a busy request. It must never be queued for later.
        self.last = id;
        if self.active() {
            return false;
        }
        self.next = 0;
        self.end = if sweep { 19 } else { 1 };
        self.run = id;
        true
    }

    pub fn active(&self) -> bool {
        self.next < self.end
    }

    pub fn current(&self) -> Option<(bool, [u8; 8], usize)> {
        if !self.active() {
            return None;
        }
        let mut payload = *b"VLT1....";
        payload[4..].copy_from_slice(&self.run.to_le_bytes());
        if self.next == 0 {
            return Some((false, payload, 8));
        }
        let index = self.next - 1;
        payload.rotate_left(4);
        payload[0] ^= index;
        Some((index >= 9, payload, usize::from(index % 9)))
    }

    /// Only a controller-confirmed send advances the pattern.
    pub fn sent(&mut self) -> Option<u32> {
        self.next += 1;
        (!self.active()).then_some(self.run)
    }

    pub fn abort(&mut self) -> u32 {
        self.next = self.end;
        self.run
    }
}
