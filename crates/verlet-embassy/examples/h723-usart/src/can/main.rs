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

mod bus;
mod observe;

use embassy_executor::Spawner;
use embassy_stm32::can::OperatingMode;
use panic_halt as _;

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(bus::config());
    let mut can = bus::controller(p.FDCAN1, p.PD0, p.PD1);
    can.set_fd_data_bitrate(2_000_000, false);
    let (_, rx, _) = can.start(OperatingMode::BusMonitoringMode).split();
    spawner.spawn(bus::receive(rx).unwrap());
    spawner.spawn(bus::control().unwrap());
}
