//! Serves two loop measurements and three receive error counts over USART1
//! at 921,600 baud, 8N1.
//!
//! PA9 is TX and PA10 is RX. Change the peripheral, the pins and the DMA
//! channels in `main` for another board.
//!
//! The `profile` feature records both tasks in `PROFILER` and lets the host
//! on the link take the events. The control task is named, with its period
//! and deadline. The link task keeps its statistics on the board. Its events
//! stay out of the ring, so serving the host queues nothing new.

#![no_std]
#![no_main]

mod serial;
mod signals;
mod tap;

use embassy_executor::Spawner;
use embassy_time::{Duration, Ticker};
use panic_halt as _;
use serial::TICK_US;
use signals::{PERIOD, TICKS};
use verlet_embassy::{self as verlet, now_us};
use verlet_firmware::runtime::Sampler;

verlet_firmware::stm32::chip!("STM32H723VG");

// Two tasks and `main`. The control tick queues five events per
// millisecond, so the ring holds 200 ms between two requests of the host.
#[cfg(feature = "profile")]
verlet::profiler!(static PROFILER: tasks = 4, events = 1024);

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(Default::default());
    // The time driver runs from here on.
    #[cfg(feature = "profile")]
    verlet::trace::start_clock();

    let sampler = serial::start(spawner, p.USART1, p.PA10, p.PA9, p.DMA1_CH0, p.DMA1_CH1);
    spawner.spawn(control(sampler).unwrap());
}

/// The 1 kHz control tick. It publishes, then samples as its last step.
/// Each tick must end before the next one is due.
#[verlet::task(period_us = TICK_US, deadline_us = TICK_US)]
async fn control(mut sampler: Sampler<'static>) -> ! {
    let mut ticker = Ticker::every(Duration::from_micros(TICK_US as u64));
    let (mut ticks, mut last) = (0u32, now_us());
    loop {
        ticker.next().await;
        let now = now_us();
        ticks = ticks.wrapping_add(1);
        TICKS.publish(ticks);
        PERIOD.publish((now - last) as u32);
        last = now;
        sampler.sample(now);
    }
}
