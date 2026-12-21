// ARM DWARF shapes used by embedded controllers. No dependency on a board or cell crate.
#![allow(dead_code)]
use core::{cell::UnsafeCell, marker::PhantomData, mem::MaybeUninit, sync::atomic::AtomicBool};

struct ConstStaticCell<T> {
    taken: AtomicBool,
    val: UnsafeCell<T>,
}

struct StaticCell<T> {
    used: AtomicBool,
    val: UnsafeCell<MaybeUninit<T>>,
}

struct Radians;
struct Quantity<U>(f32, PhantomData<U>);
struct Pair(f32, f32);

struct Axis {
    angle: Quantity<Radians>,
    value: f32,
    pair: Pair,
}

struct Control {
    yaw: Axis,
    pitch: Axis,
}

const ZERO: Axis = Axis {
    angle: Quantity(0., PhantomData),
    value: 0.,
    pair: Pair(0., 0.),
};

#[used]
static mut MOUNT: ConstStaticCell<Control> = ConstStaticCell {
    taken: AtomicBool::new(false),
    val: UnsafeCell::new(Control { yaw: ZERO, pitch: ZERO }),
};

#[used]
static mut STEERING: StaticCell<Axis> = StaticCell {
    used: AtomicBool::new(false),
    val: UnsafeCell::new(MaybeUninit::uninit()),
};
