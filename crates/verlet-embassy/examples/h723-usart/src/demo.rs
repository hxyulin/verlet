//! DM-MC02 release exercise. No motor outputs. FDCAN1 stays in internal loopback.
#![no_std]
#![no_main]

#[path = "can/bus.rs"]
mod bus;
mod motor;
#[path = "can/observe.rs"]
mod observe;
mod serial;
mod signals;
mod tap;

use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};
use embassy_executor::Spawner;
use embassy_stm32::can::{
    CanTx,
    frame::{FdFrame, Frame, Header},
};
use embassy_stm32::rcc::{Pll, PllDiv, PllMul, PllPreDiv, PllSource, mux};
use embassy_stm32::{bind_interrupts, peripherals, rng};
use embassy_time::{Duration, Ticker, with_timeout};
use panic_halt as _;
use rtt_target::{rtt_init, set_defmt_channel};
use serial::TICK_US;
use verlet_embassy::{self as verlet, now_us};
use verlet_firmware::{runtime::Sampler, watch};

bind_interrupts!(struct RngIrq {
    RNG => rng::InterruptHandler<peripherals::RNG>;
});

verlet::profiler!(static PROFILER: tasks = 8, events = 1024);

// Browse the whole array through DWARF. The catalog names just the last
// bucket, so an ordinary watch can plot long intervals without a copy.
static PERIOD_BINS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
verlet_firmware::signals! {
    "loop.long_intervals": u32 = PERIOD_BINS[3];
}

verlet_firmware::swd_parameters! {
    static PORT, IDENTITY;
    fn start(boot_id: u64);
    KP: "motor.config.kp": f32 = 0.5, range = 0.0..=5.0;
    KI: "motor.config.ki": f32 = 10.0, range = 0.0..=40.0;
    TARGET: "motor.config.target": f32 = 10.0, either = [5.0, 10.0], unit = "rad/s";
}

#[derive(verlet_firmware::Variants)]
#[repr(u8)]
enum Phase {
    Rising,
    AboveTarget,
    OnTarget,
}

verlet_firmware::variants! { "motor.phase": Phase }

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let mut config = bus::config();
    config.rcc.pll2 = Some(Pll {
        source: PllSource::HSE,
        prediv: PllPreDiv::DIV6,
        mul: PllMul::MUL96,
        divp: None,
        divq: Some(PllDiv::DIV6),
        divr: None,
    });
    config.rcc.mux.fdcansel = mux::Fdcansel::PLL2_Q;
    let p = embassy_stm32::init(config);
    verlet::trace::start_clock();
    let channels = rtt_init! {
        up: {
            0: { size: 2048, name: "Motor" }
            1: { size: 1024, name: "defmt" }
            2: { size: 512, name: "Ticks" }
        }
    };
    let mut text = channels.up.0;
    set_defmt_channel(channels.up.1);
    let mut raw = channels.up.2;
    let mut rng = rng::Rng::new(p.RNG, RngIrq);
    let mut bytes = [0; 8];
    let boot = match with_timeout(Duration::from_millis(50), rng.async_fill_bytes(&mut bytes)).await
    {
        Ok(Ok(())) => u64::from_le_bytes(bytes),
        _ => 0,
    };
    watch!("bench.boot_valid": bool = boot != 0);
    let sampler = serial::start(spawner, p.USART1, p.PA10, p.PA9, p.DMA1_CH0, p.DMA1_CH1);
    let task = control(sampler, boot).unwrap();
    let id = task.id();
    spawner.spawn(task);

    let mut can = bus::controller(p.FDCAN1, p.PD0, p.PD1);
    can.set_fd_data_bitrate(2_000_000, false);
    let (tx, rx, _) = can.into_internal_loopback_mode().split();
    spawner.spawn(bus::receive(rx).unwrap());
    spawner.spawn(bus::control().unwrap());
    spawner.spawn(loopback(tx).unwrap());

    // Formatting stays out of the control tick. Each RTT channel can drop
    // output independently when no reader is attached.
    let mut ticker = Ticker::every(Duration::from_millis(250));
    loop {
        ticker.next().await;
        let tick = signals::TICKS.last();
        if let Some(stats) = PROFILER.find(id) {
            watch!("task.control.polls": u32 = stats.polls);
            watch!("task.control.max_us": u32 = stats.poll_elapsed.max_us, unit = "us");
            watch!("task.control.misses": u32 = stats.deadline_misses);
        }
        let _ = writeln!(
            text,
            "tick={tick} kp={} ki={} target={}",
            KP.get(),
            KI.get(),
            TARGET.get()
        );
        defmt::println!("tick={=u32} period={=u32}us", tick, signals::PERIOD.last());
        raw.write(&tick.to_le_bytes());
    }
}

#[verlet::task(period_us = TICK_US, deadline_us = TICK_US)]
async fn control(mut sampler: Sampler<'static>, boot: u64) -> ! {
    let mut port = start(boot);
    let mut settings = [KP.get(), KI.get(), TARGET.get()];
    let mut motor = motor::Motor::default();
    let mut ticker = Ticker::every(Duration::from_micros(u64::from(TICK_US)));
    let (mut ticks, mut last) = (0u32, now_us());
    loop {
        ticker.next().await;
        let now = now_us();
        ticks = ticks.wrapping_add(1);
        port.service(ticks, |i, v| settings[i] = v);
        motor.step(settings);
        let error = settings[2] - motor.speed;
        let phase = if error.abs() <= 0.25 {
            Phase::OnTarget
        } else if error < 0.0 {
            Phase::AboveTarget
        } else {
            Phase::Rising
        };
        watch!("motor.phase": u8 = phase as u8);
        watch!("motor.state.speed": f32 = motor.speed, unit = "rad/s");
        watch!("motor.state.command": f32 = settings[2], unit = "rad/s");
        watch!("motor.state.error": f32 = error, unit = "rad/s");
        watch!("motor.state.drive": f32 = motor.drive);
        watch!("motor.state.trial": u32 = motor.trial);
        watch!("motor.state.trial_kp": f32 = motor.initial[0]);
        watch!("motor.state.trial_ki": f32 = motor.initial[1]);
        watch!("motor.state.gains_changed": bool = motor.changed);
        // A 5 Hz triangle for triggers, formulas and spectrum checks.
        let wave = 1.0 - (ticks % 200).abs_diff(100) as f32 / 50.0;
        watch!("bench.wave": f32 = wave);
        signals::TICKS.publish(ticks);
        let period = (now - last) as u32;
        signals::PERIOD.publish(period);
        let bin = match period {
            ..950 => 0,
            950..=1050 => 1,
            1051..1500 => 2,
            _ => 3,
        };
        PERIOD_BINS[bin].fetch_add(1, Ordering::Relaxed);
        last = now;
        sampler.sample(now);
    }
}

#[verlet::task(period_us = 50_000)]
async fn loopback(mut tx: CanTx<'static>) -> ! {
    let mut ticker = Ticker::every(Duration::from_millis(50));
    let mut sequence = 0u32;
    loop {
        ticker.next().await;
        let mut data = *b"VLT2............";
        data[4..8].copy_from_slice(&sequence.to_le_bytes());
        data[8..12].copy_from_slice(&signals::TICKS.last().to_le_bytes());
        data[12..].copy_from_slice(&TARGET.get().to_le_bytes());
        if sequence.is_multiple_of(2) {
            let frame = Frame::new_standard(0x5a1, &data[..8]).unwrap();
            tx.write(&frame).await;
        } else {
            let id = embedded_can::ExtendedId::new(0x18ff_005a).unwrap();
            let frame = FdFrame::new(Header::new_fd(id.into(), 16, false, true), &data).unwrap();
            tx.write_fd(&frame).await;
        }
        sequence = sequence.wrapping_add(1);
        watch!("bench.queued": u32 = sequence);
    }
}
