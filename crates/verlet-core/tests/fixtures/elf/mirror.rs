#![no_std]

// Example for single scalar snapshots. Each name must be unique in the image.
macro_rules! publish_f32 {
    ($name:literal, $value:expr) => {{
        use core::sync::atomic::{AtomicU32, Ordering};
        #[unsafe(link_section = ".bss.mirror")]
        #[unsafe(export_name = $name)]
        static SLOT: AtomicU32 = AtomicU32::new(0);
        let value: f32 = $value;
        SLOT.store(value.to_bits(), Ordering::Relaxed);
    }};
}

#[unsafe(no_mangle)]
pub extern "C" fn control_step(target: f32, measured: f32) {
    let error = target - measured;
    publish_f32!("verlet.yaw.error", error);
}
