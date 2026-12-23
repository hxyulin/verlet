# verlet-firmware

A `no_std` SDK for [Verlet](https://github.com/hxyulin/verlet) with no dependencies by default.
Name existing scalar fields, publish an intermediate value, or let an SWD
probe replace a gain on the control tick. The host reads the matching ELF to
discover IDs, types, units and limits.

| Macro | Use it for | Host operations |
| --- | --- | --- |
| `signals!` | A field the firmware already stores | read, subscribe |
| `watch!` | An expression at one line of code | read, subscribe |
| `swd_parameters!` | An `f32` the control tick lets a probe replace | read, subscribe, write |

```rust
use core::sync::atomic::{AtomicU32, Ordering};

static TICKS: AtomicU32 = AtomicU32::new(0);

verlet_firmware::signals! {
    "loop.count": u32 = TICKS;
}

verlet_firmware::swd_parameters! {
    static PORT;
    fn start(initial: f32);
    KP: "loop.kp": f32 = initial, range = 0.0..=2.0, unit = "A/(rad/s)";
}

fn control_task(target: f32, measured: impl Fn() -> f32) -> ! {
    let mut kp = 0.5;
    let mut control = start(kp);
    loop {
        let tick = TICKS.fetch_add(1, Ordering::Relaxed);
        // Installs an accepted gain before this tick uses it.
        control.service(tick, |_, value| kp = value);
        let error =
            verlet_firmware::watch!("loop.error": f32 = target - measured(), unit = "rad/s");
        drive(kp * error);
    }
}
```

Keep full DWARF in the host ELF (`debug = 2` in the release profile).
Pass the SDK linker script after the board script in your firmware's `build.rs`.

```rust
fn main() {
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
}
```

`signals!` adds metadata only. Check that the release build still stores the
field. `watch!` evaluates its expression once and writes one atomic slot.
`swd_parameters!` needs 32-bit compare-and-swap. Place slots and the mailbox
in probe-visible, non-cacheable RAM. A poll sees the latest value and can
miss short pulses.

## STM32 peripherals

The `stm32` feature names the part of an image and the signals that report on
each peripheral. The host lists them beside the pins, DMA requests, interrupts
and registers of the chip. It adds no dependency, flash or RAM.

```rust,ignore
verlet_firmware::stm32::chip!("STM32H723VG");
verlet_firmware::stm32::peripherals! {
    USART1 { rx_overrun: "telemetry.rx.overruns" }
}
```

## CAN receive

The `can` feature counts the CAN frames an application receives and keeps the
last ones for a probe. The application passes each frame from its own receive
task or interrupt. The observer adds no dependency, never waits and builds for
Cortex-M0. See the [CAN observer guide](https://github.com/hxyulin/verlet/blob/main/docs/can-observer.md).

```rust,ignore
verlet_firmware::can::observer! {
    static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
}
CHASSIS.record(now_us, &Frame::classic(Id::Standard(0x201), data)?);
```

## Limits

- A value is `bool`, `f32`, `u8`, `i8`, `u16`, `i16`, `u32` or `i32`, written
  by that name. A type alias does not compile.
- Publish an enum as an integer. Label an existing signal with
  `verlet_firmware::variants! { "motor.mode": u8, open { 0 => "Idle", 1 => "Run" } }`.
  With the `derive` feature, add `#[derive(verlet_firmware::Variants)]` to a
  fieldless `#[repr(u8)]` enum and use `verlet_firmware::variants! { "motor.mode": Mode }`.
- There is no `u64`, `i64`, `f64`, `usize`, array or record value. The
  host reads one value in one aligned transfer of at most 32 bits. Declare
  array elements one by one.
- A writable parameter is `f32`. Its rule is `range = min..=max`, both ends
  included, or `either = [a, b]`. Rules are finite constants. Firmware
  rejects an infinite or NaN request under any rule.
- Each value is read alone. Two signals can come from different ticks, and
  a `signals!` read can catch a field mid-update.
- A slot starts at zero. The host cannot tell that from a published zero.
- A parameter lives in RAM and returns to its initial value after a reset.
- An ID uses ASCII letters, digits, `_`, `-` and `.`, with no empty
  segment. One ID cannot extend another with a dot: `motor` and `motor.kp`
  do not coexist.

`capabilities!` is the longer form behind `watch!`. It can declare an
operation without binding it to storage. The host lists such a
catalog-only operation and cannot use it. Run
`verlet --elf "$ELF" --chip "$CHIP" capabilities --check` on the release
ELF in CI. It exits nonzero if any declared operation lacks an available
binding.

See the [SDK guide](https://github.com/hxyulin/verlet/blob/main/docs/firmware-sdk.md)
for memory placement, firmware identity and the cost of each form.

Licensed under MIT or Apache-2.0 at your option.
