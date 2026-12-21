#![no_std]

pub mod control {
    #[repr(C)]
    pub struct Motor {
        pub flags: u8,
        pub current: f32,
    }

    #[repr(C)]
    pub struct State {
        pub motors: [Motor; 2],
        pub ptr: *const f32,
    }

    #[used]
    pub static mut GIMBAL: State = State {
        motors: [Motor { flags: 1, current: 0.0 }, Motor { flags: 2, current: 1.0 }],
        ptr: core::ptr::null(),
    };

    #[unsafe(no_mangle)]
    pub static mut C_COUNTER: u32 = 0;
}

// A legacy linker spelling without a nightly toolchain.
#[unsafe(export_name = "_ZN3app6LEGACY17h0123456789abcdefE")]
pub static mut LEGACY: f32 = 0.0;

// Rust can move the wider field before the byte.
pub struct Reordered {
    pub flag: u8,
    pub gain: f32,
}

#[used]
pub static mut STATE: Reordered = Reordered { flag: 0, gain: 0.0 };

#[used]
pub static mut CELL: core::mem::MaybeUninit<f32> = core::mem::MaybeUninit::uninit();

mod wrappers;
