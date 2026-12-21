// Tag layouts chosen by rustc. No dependency on a board crate.
#![no_std]
#![allow(dead_code)]
use core::num::NonZeroU32;

pub enum Mode {
    Idle,
    Run = 3,
    Fault = 7,
}

#[repr(i8)]
pub enum Direction {
    Reverse = -1,
    Stop,
    Forward,
}

pub enum Command {
    Idle,
    Velocity { target: f32, limit: f32 },
    Position(f32),
    Torque(Option<f32>),
}

// LLVM shortens the first tag to one sign-extended byte.
#[repr(i16)]
pub enum Offset {
    Below(f32) = -2,
    Above(f32) = 300,
}

pub enum Only {
    One(f32),
}

pub enum Never {}

pub struct Axis {
    pub command: Command,
    pub targets: [Option<f32>; 2],
    pub mode: Mode,
}

macro_rules! statics {
    ($($name:ident: $ty:ty = $value:expr;)*) => {
        $(#[used] pub static mut $name: $ty = $value;)*
    };
}

statics! {
    MODE: Mode = Mode::Idle;
    DIRECTION: Direction = Direction::Stop;
    AXIS: Axis = Axis { command: Command::Idle, targets: [None, Some(1.0)], mode: Mode::Run };
    SETPOINT: Option<f32> = None;
    PENDING: Option<Mode> = None;
    NESTED: Option<Option<bool>> = None;
    TICKET: Option<NonZeroU32> = None;
    SOURCE: Option<&'static f32> = None;
    DEADLINE: Option<u64> = None;
    REPLY: Result<u16, Mode> = Ok(0);
    OFFSET: Offset = Offset::Below(0.0);
    ONLY: Only = Only::One(0.0);
    TRIED: Option<Option<f32>> = None;
    UNSET: Result<f32, Never> = Ok(0.0);
}
