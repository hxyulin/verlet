//! Active, two-node Classic CAN fixture for an isolated DM-MC02 bench.
#![no_std]
#![no_main]

mod bus;
mod observe;
mod pattern;

use embassy_executor::Spawner;
use embassy_stm32::can::{CanTx, frame::Frame};
use embassy_stm32::{bind_interrupts, pac, peripherals, rng};
use embassy_time::{Duration, Instant, Ticker, with_timeout};
use panic_halt as _;
use verlet_firmware::watch;

bind_interrupts!(struct RngIrq {
    RNG => rng::InterruptHandler<peripherals::RNG>;
});

verlet_firmware::swd_parameters! {
    static PORT, IDENTITY;
    fn start(boot_id: u64);
    RUN: "bench.run_id": f32 = 0.0, range = 0.0..=16777215.0;
    SWEEP: "bench.sweep": f32 = 0.0, either = [0.0, 1.0];
}

const PERIOD: Duration = Duration::from_millis(20);
const TIMEOUT: Duration = Duration::from_millis(10);

struct Pending {
    slot: usize,
    deadline: Instant,
}

impl Pending {
    async fn submit(tx: &mut CanTx<'static>, frame: &Frame) -> Result<Self, ()> {
        let can = pac::FDCAN1;
        let fifo = can.txfqs().read();
        let mode = can.cccr().read();
        if mode.init()
            || !mode.dar()
            || can.psr().read().bo()
            || fifo.tfqf()
            || can.txbrp().read().0 != 0
        {
            return Err(());
        }
        // Sole producer with one outstanding request. Embassy uses this put
        // index when the FIFO has space. write() only enqueues the frame.
        let slot = usize::from(fifo.tfqpi());
        if !matches!(with_timeout(TIMEOUT, tx.write(frame)).await, Ok(None)) {
            can.txbcr().write(|w| w.set_cr(slot, true));
            return Err(());
        }
        Ok(Self {
            slot,
            deadline: Instant::now() + TIMEOUT,
        })
    }

    fn poll(&self, now: Instant) -> Option<bool> {
        let can = pac::FDCAN1;
        if !can.txbrp().read().trp(self.slot) {
            return Some(can.txbto().read().to(self.slot));
        }
        if now >= self.deadline || can.psr().read().bo() {
            can.txbcr().write(|w| w.set_cr(self.slot, true));
            return Some(false);
        }
        None
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(bus::config());
    let mut can = bus::controller(p.FDCAN1, p.PD0, p.PD1);
    let mut rng = rng::Rng::new(p.RNG, RngIrq);
    let mut bytes = [0; 8];
    let boot = match with_timeout(Duration::from_millis(50), rng.async_fill_bytes(&mut bytes)).await
    {
        Ok(Ok(())) => u64::from_le_bytes(bytes),
        _ => 0, // BootControl stays read-only.
    };
    can.set_config(
        can.config()
            .set_automatic_retransmit(false)
            .set_automatic_bus_off_recovery(false),
    );
    let (mut tx, rx, _) = can.into_normal_mode().split();
    spawner.spawn(bus::receive(rx).unwrap());
    spawner.spawn(bus::control().unwrap());

    let mut control = start(boot);
    let mut runs = pattern::Runs::default();
    let mut pending: Option<Pending> = None;
    let mut next = Instant::now();
    let mut ticker = Ticker::every(Duration::from_millis(1));
    let (mut ticks, mut sent, mut rejected) = (0u32, 0u32, 0u32);
    let (mut completed, mut failed) = (0, 0);
    loop {
        ticker.next().await;
        ticks = ticks.wrapping_add(1);
        control.service(ticks, |index, value| {
            if index == 0 && !runs.arm(value, SWEEP.get() == 1.0) {
                rejected = rejected.wrapping_add(1);
            }
        });
        let now = Instant::now();
        if let Some(ok) = pending.as_ref().and_then(|p| p.poll(now)) {
            pending = None;
            if ok {
                sent = sent.wrapping_add(1);
                if let Some(id) = runs.sent() {
                    completed = id;
                }
            } else {
                failed = runs.abort();
            }
        }
        if pending.is_none()
            && now >= next
            && let Some((extended, bytes, len)) = runs.current()
        {
            let frame = if extended {
                Frame::new_extended(u32::from(pattern::ID), &bytes[..len])
            } else {
                Frame::new_standard(pattern::ID, &bytes[..len])
            }
            .unwrap();
            match Pending::submit(&mut tx, &frame).await {
                Ok(request) => pending = Some(request),
                Err(()) => failed = runs.abort(),
            }
            next = Instant::now() + PERIOD;
        }
        watch!("bench.ticks": u32 = ticks);
        watch!("bench.tx": u32 = sent);
        watch!("bench.completed": u32 = completed);
        watch!("bench.failed": u32 = failed);
        watch!("bench.rejected": u32 = rejected);
        watch!("bench.active": bool = runs.active());
    }
}
