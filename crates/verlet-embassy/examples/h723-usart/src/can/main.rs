//! Receives from FDCAN1 and lets a debug probe watch the frames.
//!
//! PD0 is RX and PD1 is TX. The controller runs in bus monitoring mode, so
//! it never drives the bus: no frame, no acknowledge and no error flag. An
//! application that takes part in the bus uses `NormalOperationMode`.
//!
//! The receive task is the only writer of the observer. The HAL keeps its
//! interrupt handler and no handler is added.

#![no_std]
#![no_main]

mod observe;

use embassy_executor::Spawner;
use embassy_stm32::can::enums::BusError;
use embassy_stm32::can::frame::FdEnvelope;
use embassy_stm32::can::{self, Can, CanConfigurator, OperatingMode};
use embassy_stm32::rcc::{Hse, HseMode, mux};
use embassy_stm32::time::Hertz;
use embassy_stm32::{bind_interrupts, pac, peripherals};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Ticker};
use embedded_can::Id as HalId;
use observe::{Parts, observe};
use panic_halt as _;
use verlet_firmware::can::Id;

verlet_firmware::stm32::chip!("STM32H723VG");

/// The crystal on the board. The bit timing derives from it. The internal
/// oscillator is not accurate enough for a CAN bus.
const HSE: Hertz = Hertz(24_000_000);
const NOMINAL_BITRATE: u32 = 1_000_000;
const DATA_BITRATE: u32 = 2_000_000;

bind_interrupts!(struct Irqs {
    FDCAN1_IT0 => can::IT0InterruptHandler<peripherals::FDCAN1>;
    FDCAN1_IT1 => can::IT1InterruptHandler<peripherals::FDCAN1>;
});

verlet_firmware::can::observer! {
    /// The last 32 frames in full, classic and CAN FD.
    static CHASSIS: "chassis.can", capacity = 32, payload = 64, instance = FDCAN1;
}

// The same counters as ordinary signals, for plots and subscriptions. They
// name words of the observer and add no storage or code.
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

/// Frames on their way to the control task. The application owns this queue,
/// so it knows when a frame did not fit.
static INBOX: Channel<CriticalSectionRawMutex, FdEnvelope, 8> = Channel::new();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: HSE,
        mode: HseMode::Oscillator,
    });
    config.rcc.mux.fdcansel = mux::Fdcansel::HSE;
    let p = embassy_stm32::init(config);

    let mut can = CanConfigurator::new(p.FDCAN1, p.PD0, p.PD1, Irqs);
    can.set_bitrate(NOMINAL_BITRATE);
    // Accepts CAN FD frames as well. Classic frames keep arriving.
    can.set_fd_data_bitrate(DATA_BITRATE, false);
    let can = can.start(OperatingMode::BusMonitoringMode);

    spawner.spawn(receive(can).unwrap());
    spawner.spawn(control().unwrap());
}

/// The HAL's envelope, field by field.
fn parts(envelope: &FdEnvelope) -> Parts<'_> {
    let header = envelope.frame.header();
    Parts {
        time_us: envelope.ts.as_micros(),
        id: match *header.id() {
            HalId::Standard(id) => Id::Standard(id.as_raw()),
            HalId::Extended(id) => Id::Extended(id.as_raw()),
        },
        fdf: header.fdcan(),
        brs: header.bit_rate_switching(),
        rtr: header.rtr(),
        data: envelope.frame.data(),
    }
}

/// Reports and clears the controller's message lost flags.
///
/// The HAL neither reads nor clears them, so they stay set until this runs.
/// Writing one clears a flag and writing zero leaves the others alone.
fn check_fifo_loss() {
    let ir = pac::FDCAN1.ir();
    let flags = ir.read();
    for fifo in 0..2 {
        if flags.rfl(fifo) {
            ir.write(|w| w.set_rfl(fifo, true));
            CHASSIS.report_fifo_loss();
        }
    }
}

/// Waits like `Can::read_fd` and returns exactly what it returned.
async fn read(can: &mut Can<'static>) -> Result<FdEnvelope, BusError> {
    let result = can.read_fd().await;
    check_fifo_loss();
    observe(&CHASSIS, result, parts)
}

/// The application's receive path, and the only writer of `CHASSIS`.
#[embassy_executor::task]
async fn receive(mut can: Can<'static>) -> ! {
    loop {
        if let Ok(envelope) = read(&mut can).await
            && INBOX.try_send(envelope).is_err()
        {
            CHASSIS.report_queue_drops(1);
        }
    }
}

/// Stands for the application's use of the frames.
#[embassy_executor::task]
async fn control() -> ! {
    let mut ticker = Ticker::every(Duration::from_millis(1));
    let mut used = 0u32;
    loop {
        ticker.next().await;
        while INBOX.try_receive().is_ok() {
            used = used.wrapping_add(1);
        }
        verlet_firmware::watch!("control.frames": u32 = used);
    }
}
