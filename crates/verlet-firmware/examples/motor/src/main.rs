//! A speed controller that publishes its measurement and active gain.
#![no_std]
#![no_main]

#[cfg(feature = "can")]
pub mod can;

use core::panic::PanicInfo;

// Catalog-only: described in the ELF and never bound to storage. These add
// nothing to the image, and a host cannot read them.
#[cfg(feature = "declarations")]
verlet_firmware::capabilities! {
    "motor.current": f32 {
        roles: [signal],
        unit: "A",
        operations: [read, subscribe],
    }
    "motor.temperature": i16 {
        roles: [signal],
        unit: "°C",
        operations: [read],
    }
}

// Each mirror adds its slot and the stores in `control_step`.
#[cfg(feature = "mirrors")]
verlet_firmware::capabilities! {
    "motor.speed": f32 {
        roles: [signal],
        unit: "rad/s",
        operations: [read, subscribe],
        mirror: static SPEED [read, subscribe],
    }
    // Clients can inspect the gain. A write needs a firmware handler, which
    // a mirror cannot provide.
    "motor.kp": f32 {
        roles: [parameter, signal],
        operations: [read, write],
        mirror: static KP [read],
    }
    "motor.saturated": bool {
        roles: [signal],
        operations: [read, subscribe],
        mirror: static SATURATED [read, subscribe],
    }
}

// Names the part, and the timer that a driver would take the speed from.
#[cfg(feature = "stm32")]
verlet_firmware::stm32::chip!("STM32H723VG");
#[cfg(feature = "stm32")]
verlet_firmware::stm32::peripherals! {
    TIM1 { speed: "motor.speed", saturated: "motor.saturated" }
    ADC1 {}
}

#[cfg(feature = "state")]
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(feature = "state")]
static COUNTERS: [AtomicU32; 80] = [const { AtomicU32::new(0) }; 80];

#[cfg(feature = "direct")]
verlet_firmware::signals! {
    "motor.count": u32 = COUNTERS[79];
}

#[cfg(feature = "modes")]
#[cfg_attr(feature = "variants", derive(verlet_firmware::Variants))]
#[repr(i8)]
enum Mode {
    Reverse = -1,
    Idle,
    Forward = 1 << 2,
}

#[cfg(feature = "variants")]
verlet_firmware::variants! { "motor.mode": Mode }

#[cfg(feature = "variants")]
verlet_firmware::variants! {
    "motor.status": u32, open {
        0 => "OK", 1 => "Limited", 1 => "Saturated", u32::MAX => "Fault"
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn control_step(target: f32, speed: f32, kp: f32) -> f32 {
    #[cfg(feature = "state")]
    COUNTERS[79].fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "watch")]
    verlet_firmware::watch!("motor.error": f32 = target - speed, unit = "rad/s");

    let demand = kp * (target - speed);
    let output = demand.clamp(-1.0, 1.0);
    #[cfg(feature = "modes")]
    {
        let mode = if output > 0.0 {
            Mode::Forward
        } else if output < 0.0 {
            Mode::Reverse
        } else {
            Mode::Idle
        };
        verlet_firmware::watch!("motor.mode": i8 = mode as i8);
        verlet_firmware::watch!("motor.status": u32 = u32::from(output != demand));
    }

    #[cfg(feature = "mirrors")]
    {
        SPEED.publish(speed);
        KP.publish(kp);
        SATURATED.publish(output != demand);
    }

    output
}

/// A gain that a request can replace on a control tick.
///
/// Each function stands for one context. Nothing calls them in this image, so
/// they take their handles as arguments and the compiler cannot fold the
/// state away. `build.rs` keeps them linked.
#[cfg(feature = "parameters")]
pub mod tuning {
    use verlet_firmware::{
        Parameter, Reader, State,
        exchange::{Client, Control, Exchange, Reply, Request},
    };

    /// Up to four requests wait for the control tick or for the transport.
    pub type Requests = Exchange<4>;

    // RAM on this target. docs/firmware-sdk.md quotes these numbers.
    const _: () = {
        assert!(size_of::<Requests>() == 92);
        assert!(size_of::<Parameter<f32>>() == 36);
        assert!(size_of::<Tuning>() == 20);
    };

    /// What each context keeps after startup.
    pub struct Tuning {
        pub client: Client<'static, 4>,
        pub control: Control<'static, 1, 4>,
        pub kp: Reader<'static, f32>,
    }

    /// Startup: hands out the halves of storage that lives for the whole run.
    #[unsafe(no_mangle)]
    pub fn tuning_start(
        kp: &'static mut Parameter<f32>,
        requests: &'static mut Requests,
    ) -> Tuning {
        let (writer, kp) = kp.split();
        let (client, control) = requests.split([writer]);
        Tuning {
            client,
            control,
            kp,
        }
    }

    /// Transport context: the gain and the revision a request must name.
    #[unsafe(no_mangle)]
    pub fn tuning_state(kp: Reader<'static, f32>) -> Option<State<f32>> {
        kp.state()
    }

    /// Transport context: false if the request was refused before the tick.
    #[unsafe(no_mangle)]
    pub fn tuning_submit(client: &mut Client<'static, 4>, request: Request) -> bool {
        client.submit(request).is_ok()
    }

    /// Transport context.
    #[unsafe(no_mangle)]
    pub fn tuning_take(client: &mut Client<'static, 4>) -> Option<Reply> {
        client.take()
    }

    /// Control context: decides one request, then returns the gain that is
    /// active for this tick. Pass it to `control_step`.
    #[unsafe(no_mangle)]
    pub fn tuning_tick(
        control: &mut Control<'static, 1, 4>,
        kp: Reader<'static, f32>,
        tick: u32,
    ) -> f32 {
        control.service(tick);
        kp.get()
    }
}

/// Alternative to a transport task and queue when one probe owns the link.
#[cfg(feature = "swd")]
pub mod swd {
    #[cfg(feature = "identity")]
    use verlet_firmware::swd::BootControl as Control;
    #[cfg(not(feature = "identity"))]
    use verlet_firmware::swd::Control;

    #[cfg(feature = "identity")]
    verlet_firmware::swd_parameters! {
        static PORT, IDENTITY;
        fn start(boot_id: u64, gain: f32);
        GAIN: "motor.gain": f32 = gain, range = 0.0..=2.0;
        SIGN: "motor.sign": f32 = 1.0, either = [-1.0, 1.0];
    }

    #[cfg(feature = "identity")]
    #[unsafe(no_mangle)]
    pub fn swd_start(boot_id: u64) -> Control<'static, 2> {
        start(boot_id, 1.0)
    }

    #[cfg(not(feature = "identity"))]
    verlet_firmware::swd_parameters! {
        static PORT;
        fn start(gain: f32);
        GAIN: "motor.gain": f32 = gain, range = 0.0..=2.0;
        SIGN: "motor.sign": f32 = 1.0, either = [-1.0, 1.0];
    }

    #[cfg(not(feature = "identity"))]
    #[unsafe(no_mangle)]
    pub fn swd_start() -> Control<'static, 2> {
        start(1.0)
    }

    #[unsafe(no_mangle)]
    pub fn swd_tick(control: &mut Control<'static, 2>, tick: u32) -> f32 {
        control.service(tick, |_, _| {});
        SIGN.get() * GAIN.get()
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}
