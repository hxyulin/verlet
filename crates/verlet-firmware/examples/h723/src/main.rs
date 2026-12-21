//! SWD bench for the STM32H723VG on OmniCtrl 2 Pro.
#![no_main]
#![no_std]

use cortex_m::peripheral::SCB;
use cortex_m_rt::entry;
use panic_halt as _;
use stm32_metapac::{DBGMCU, PWR, RCC, TIM2};
use verlet_firmware::Mirror;

verlet_firmware::capabilities! {
    "bench.heartbeat": u32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static HEARTBEAT [read, subscribe],
    }
    "bench.max_gap_us": u32 {
        roles: [signal], unit: "us", operations: [read, subscribe],
        mirror: static MAX_GAP_US [read, subscribe],
    }
    "bench.missed": u32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static MISSED [read, subscribe],
    }
    "bench.wave": f32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static WAVE [read, subscribe],
    }
    "bench.state": u8 {
        roles: [signal], operations: [read, subscribe],
        mirror: static STATE [read, subscribe],
    }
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
        let phase = heartbeat % 2_000;
        STATE.publish((phase / 500) as u8);
        WAVE.publish(1.0 - phase.abs_diff(1_000) as f32 / 500.0);
        MAX_GAP_US.publish(max_gap);
        MISSED.publish(missed);
        HEARTBEAT.publish(heartbeat);
        CACHED.value.publish(heartbeat);
        CLEANED.value.publish(heartbeat);
        core.SCB.clean_dcache_by_ref(&CLEANED);
    }
}
