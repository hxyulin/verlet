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

mod signals;
mod tap;

use embassy_executor::Spawner;
use embassy_stm32::mode::Async;
use embassy_stm32::usart::{self, RingBufferedUartRx, Uart, UartTx};
use embassy_stm32::{bind_interrupts, dma, peripherals};
use embassy_time::{Duration, Ticker};
use panic_halt as _;
use signals::{CATALOG, PERIOD, TICKS};
use static_cell::StaticCell;
use tap::{Report, Tap};
use verlet_embassy as verlet;
use verlet_embassy::{Notify, now_us, serve};
use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime, Sampler};

verlet_firmware::stm32::chip!("STM32H723VG");

const BAUD: u32 = 921_600;
const TICK_US: u32 = 1_000;

bind_interrupts!(struct Irqs {
    USART1 => usart::InterruptHandler<peripherals::USART1>;
    DMA1_STREAM0 => dma::InterruptHandler<peripherals::DMA1_CH0>;
    DMA1_STREAM1 => dma::InterruptHandler<peripherals::DMA1_CH1>;
});

// Names the driver whose errors the three counters report. Move this block
// with the driver. The signal IDs stay the same.
verlet_firmware::stm32::peripherals! {
    USART1 {
        rx_overrun: "telemetry.rx.overruns",
        rx_framing: "telemetry.rx.framing",
        rx_noise: "telemetry.rx.noise",
    }
}

/// The driver errors that have a counter. `Overrun` covers the USART
/// overrun flag and a full DMA ring. The driver reports both the same way.
fn report(error: &usart::Error) -> Option<Report> {
    match error {
        usart::Error::Overrun => Some(Report::Overrun),
        usart::Error::Framing => Some(Report::Framing),
        usart::Error::Noise => Some(Report::Noise),
        _ => None,
    }
}

// Two tasks and `main`. The control tick queues five events per
// millisecond, so the ring holds 200 ms between two requests of the host.
#[cfg(feature = "profile")]
verlet::profiler!(static PROFILER: tasks = 4, events = 1024);

static NOTIFY: Notify = Notify::new();

/// Runs in the control tick after it queues a record.
fn wake() {
    NOTIFY.signal();
}

static RUNTIME: StaticCell<Runtime<4, 1024>> = StaticCell::new();
/// 2.7 ms of input at 921,600 baud.
static RX_RING: StaticCell<[u8; 256]> = StaticCell::new();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(Default::default());
    // The time driver runs from here on.
    #[cfg(feature = "profile")]
    verlet::trace::start_clock();

    let mut config = usart::Config::default();
    config.baudrate = BAUD;
    let uart = Uart::new(
        p.USART1, p.PA10, p.PA9, p.DMA1_CH0, p.DMA1_CH1, Irqs, config,
    )
    .unwrap();
    let (tx, rx) = uart.split();
    // Count the driver's own error before `serve` sees a generic one.
    let rx = Tap::new(rx.into_ring_buffered(RX_RING.init([0; 256])), report);

    let runtime = RUNTIME.init(Runtime::new(
        &CATALOG,
        Config {
            tick_us: TICK_US,
            link: Link::serial(BAUD),
            wake: Some(wake),
            #[cfg(feature = "profile")]
            trace: Some(&PROFILER),
            ..Config::DEFAULT
        },
    ));
    let (sampler, port) = runtime.split();

    let link = link(FramedPort::new(port), rx, tx).unwrap();
    #[cfg(feature = "profile")]
    PROFILER.mute(link.id());
    spawner.spawn(link);
    spawner.spawn(control(sampler).unwrap());
}

/// Moves frames between the runtime and the USART.
#[embassy_executor::task]
async fn link(
    mut port: FramedPort<'static>,
    mut rx: Tap<RingBufferedUartRx<'static>>,
    mut tx: UartTx<'static, Async>,
) -> ! {
    serve(&mut port, &mut rx, &mut tx, &NOTIFY).await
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
