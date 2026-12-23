//! Observers of received CAN frames, one for each capture mode.
//!
//! This image has no CAN driver. Each function stands for the place where an
//! application already holds a received frame. `build.rs` keeps them linked.

use verlet_firmware::can::{self, Fd, Frame, FrameError, Id};

can::observer! {
    /// Complete classic frames.
    pub static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
    /// Complete CAN FD frames.
    pub static ARM: "arm.can", capacity = 16, payload = 64, instance = FDCAN2;
    /// Identifiers, lengths and times without data.
    pub static GIMBAL: "gimbal.can", capacity = 32, payload = 0, instance = FDCAN3;
    /// Statistics only, on a controller without a name.
    pub static SPARE: "spare.can", capacity = 0, payload = 0;
}

// The counters are ordinary words, so they can also be ordinary signals. No
// copy and no code. An ID cannot extend `chassis.can` with a dot.
verlet_firmware::signals! {
    "chassis.can_rx.frames": u32 = CHASSIS.header.rx_lo;
    "chassis.can_rx.errors": u32 = CHASSIS.header.errors;
    "chassis.can_rx.fifo_loss": u32 = CHASSIS.header.fifo_loss;
    "chassis.can_rx.queue_drops": u32 = CHASSIS.header.queue_drops;
}

verlet_firmware::stm32::peripherals! {
    FDCAN1 {
        frames: "chassis.can_rx.frames",
        errors: "chassis.can_rx.errors",
        fifo_loss: "chassis.can_rx.fifo_loss",
        queue_drops: "chassis.can_rx.queue_drops",
    }
}

/// The receive interrupt of a classic controller, after it read one frame.
/// `fifo_lost` is the controller's latched loss flag, which it then cleared.
#[unsafe(no_mangle)]
pub fn can_interrupt(now_us: u64, id: u16, data: &[u8], fifo_lost: bool) -> Result<(), FrameError> {
    if fifo_lost {
        CHASSIS.report_fifo_loss();
    }
    let frame = Frame::classic(Id::Standard(id), data)?;
    CHASSIS.record(now_us, &frame);
    GIMBAL.record(now_us, &frame);
    SPARE.record(now_us, &frame);
    Ok(())
}

/// The receive path of a CAN FD controller, for a frame with FDF set.
#[unsafe(no_mangle)]
pub fn can_fd(now_us: u64, id: u32, data: &[u8], bits: Fd) -> Result<(), FrameError> {
    ARM.record(now_us, &Frame::fd(Id::Extended(id), data, bits)?);
    Ok(())
}

/// What the driver and the application's own queue reported.
#[unsafe(no_mangle)]
pub fn can_drops(driver_error: bool, refused: u32) {
    if driver_error {
        CHASSIS.report_error();
    }
    CHASSIS.report_queue_drops(refused);
}
