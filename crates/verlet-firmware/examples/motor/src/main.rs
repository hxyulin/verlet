//! A speed controller that publishes its measurement and active gain.
#![no_std]
#![no_main]

use core::panic::PanicInfo;

// Described in the ELF and never published. These add nothing to the image.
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

#[unsafe(no_mangle)]
pub extern "C" fn control_step(target: f32, speed: f32, kp: f32) -> f32 {
    let demand = kp * (target - speed);
    let output = demand.clamp(-1.0, 1.0);

    #[cfg(feature = "mirrors")]
    {
        SPEED.publish(speed);
        KP.publish(kp);
        SATURATED.publish(output != demand);
    }

    output
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}
