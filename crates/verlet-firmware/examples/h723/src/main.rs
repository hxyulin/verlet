//! SWD bench for the STM32H723VG on OmniCtrl 2 Pro.
#![no_main]
#![no_std]

use cortex_m::peripheral::SCB;
use cortex_m_rt::entry;
use panic_halt as _;
use stm32_metapac::{DBGMCU, PWR, RCC, TIM2};
use verlet_firmware::{Mirror, capabilities, signals, swd_parameters, watch};

// The long form: one slot published before the loop, bound to `read` only.
capabilities! {
    "bench.signed": i16 {
        roles: [signal], operations: [read],
        mirror: static SIGNED [read],
    }
    "bench.reference": f32 {
        roles: [signal], operations: [read],
        mirror: static REFERENCE [read],
    }
    "bench.dcache": bool {
        roles: [signal], operations: [read],
        mirror: static DCACHE [read],
    }
}

// Existing storage, named without a copy. Both words sit in cached AXI SRAM,
// so a probe sees `bench.cached` only when the cache happens to write it back.
signals! {
    "bench.cached": u32 = CACHED.value;
    "bench.cleaned": u32 = CLEANED.value;
}

// One gain a probe can replace on a tick. The slot and mailbox sit in DTCM.
#[cfg(not(feature = "identity"))]
swd_parameters! {
    static PORT;
    fn start(gain: f32);
    GAIN: "bench.gain": f32 = gain, range = 0.0..=2.0;
}

// The same gain behind a boot check. See `boot_id`.
#[cfg(feature = "identity")]
swd_parameters! {
    static PORT, IDENTITY;
    fn start(boot_id: u64, gain: f32);
    GAIN: "bench.gain": f32 = gain, range = 0.0..=2.0;
}

/// Two words from the hardware generator, or zero if it delivers none in
/// time. Zero publishes the gain and rejects every write.
#[cfg(feature = "identity")]
fn boot_id() -> u64 {
    use stm32_metapac::RNG;
    const TRIES: u32 = 1_000_000;
    // After reset the generator takes its kernel clock from HSI48.
    RCC.cr().modify(|w| w.set_hsi48on(true));
    if !(0..TRIES).any(|_| RCC.cr().read().hsi48rdy()) {
        return 0;
    }
    RCC.ahb2enr().modify(|w| w.set_rngen(true));
    let _ = RCC.ahb2enr().read();
    RNG.cr().modify(|w| w.set_rngen(true));
    let mut words = [0u32; 2];
    for word in &mut words {
        let mut tries = 0;
        *word = loop {
            let status = RNG.sr().read();
            if status.seis() || status.ceis() || tries == TRIES {
                return 0;
            }
            if status.drdy() {
                break RNG.dr().read();
            }
            tries += 1;
        };
    }
    u64::from(words[0]) | u64::from(words[1]) << 32
}

#[repr(C, align(32))]
struct CacheLine {
    value: Mirror<u32>,
}

// SAFETY: The linker reserves distinct AXI lines. main initializes both before use.
#[used]
#[unsafe(link_section = ".axi")]
static CACHED: CacheLine = CacheLine {
    value: Mirror::new(),
};
// SAFETY: As above.
#[used]
#[unsafe(link_section = ".axi")]
static CLEANED: CacheLine = CacheLine {
    value: Mirror::new(),
};

#[entry]
fn main() -> ! {
    let mut core = cortex_m::Peripherals::take().unwrap();
    PWR.cr3().modify(|w| {
        w.set_sden(false);
        w.set_ldoen(true);
        w.set_bypass(false);
    });
    while !PWR.csr1().read().actvosrdy() {}

    CACHED.value.publish(0);
    CLEANED.value.publish(0);
    core.SCB.enable_dcache(&mut core.CPUID);
    // Bring both lines into cache even on a write miss policy of no allocation.
    let _ = CACHED.value.last();
    let _ = CLEANED.value.last();
    DCACHE.publish(SCB::dcache_enabled());
    SIGNED.publish(-1234);
    REFERENCE.publish(12.5);

    // Reset clocks give TIM2 64 MHz from HSI. Latch the divider before counting.
    RCC.apb1lenr().modify(|w| w.set_tim2en(true));
    let _ = RCC.apb1lenr().read();
    DBGMCU.apb1lfzr1().modify(|w| w.set_tim2(false));
    TIM2.psc().write_value(63);
    TIM2.egr().write(|w| w.set_ug(true));
    TIM2.cr1().modify(|w| w.set_cen(true));

    let mut gain = 1.0;
    #[cfg(not(feature = "identity"))]
    let mut control = start(gain);
    #[cfg(feature = "identity")]
    let mut control = start(boot_id(), gain);

    const PERIOD_US: u32 = 1_000;
    let mut previous = TIM2.cnt().read();
    let mut scheduled = previous;
    let mut heartbeat = 0u32;
    let mut missed = 0u32;
    let mut max_gap = 0;
    loop {
        let now = TIM2.cnt().read();
        let elapsed = now.wrapping_sub(scheduled);
        if elapsed < PERIOD_US {
            continue;
        }
        let periods = elapsed / PERIOD_US;
        scheduled = scheduled.wrapping_add(periods * PERIOD_US);
        missed = missed.wrapping_add(periods - 1);
        max_gap = max_gap.max(now.wrapping_sub(previous));
        previous = now;

        heartbeat = heartbeat.wrapping_add(1);
        // Decide at most one request before this update uses the gain.
        control.service(heartbeat, |_, value| gain = value);
        let phase = heartbeat % 2_000;
        // The short form: each line owns one slot, bound to read and subscribe.
        watch!("bench.state": u8 = (phase / 500) as u8);
        let wave = watch!("bench.wave": f32 = 1.0 - phase.abs_diff(1_000) as f32 / 500.0);
        watch!("bench.scaled": f32 = gain * wave);
        watch!("bench.max_gap_us": u32 = max_gap, unit = "us");
        watch!("bench.missed": u32 = missed);
        watch!("bench.heartbeat": u32 = heartbeat);
        CACHED.value.publish(heartbeat);
        CLEANED.value.publish(heartbeat);
        core.SCB.clean_dcache_by_ref(&CLEANED);
    }
}
