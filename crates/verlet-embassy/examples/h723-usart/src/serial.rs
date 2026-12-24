//! Shared 921600 baud USART1 runtime, including the optional task trace.
#[cfg(feature = "profile")]
use crate::PROFILER;
use crate::{
    signals::CATALOG,
    tap::{Report, Tap},
};
use embassy_executor::Spawner;
use embassy_stm32::mode::Async;
use embassy_stm32::usart::{self, RingBufferedUartRx, Uart, UartTx};
use embassy_stm32::{bind_interrupts, dma, peripherals};
use static_cell::StaticCell;
use verlet_embassy::{Notify, serve};
use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime, Sampler};

const BAUD: u32 = 921_600;
pub const TICK_US: u32 = 1_000;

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

static NOTIFY: Notify = Notify::new();

/// Runs in the control tick after it queues a record.
fn wake() {
    NOTIFY.signal();
}

static RUNTIME: StaticCell<Runtime<4, 1024>> = StaticCell::new();
/// 2.7 ms of input at 921,600 baud.
static RX_RING: StaticCell<[u8; 256]> = StaticCell::new();

pub fn start(
    spawner: Spawner,
    port: embassy_stm32::Peri<'static, peripherals::USART1>,
    rx: embassy_stm32::Peri<'static, peripherals::PA10>,
    tx: embassy_stm32::Peri<'static, peripherals::PA9>,
    tx_dma: embassy_stm32::Peri<'static, peripherals::DMA1_CH0>,
    rx_dma: embassy_stm32::Peri<'static, peripherals::DMA1_CH1>,
) -> Sampler<'static> {
    let mut config = usart::Config::default();
    config.baudrate = BAUD;
    let uart = Uart::new(port, rx, tx, tx_dma, rx_dma, Irqs, config).unwrap();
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
    sampler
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
