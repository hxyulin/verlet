# Observe received CAN frames from firmware

An application that receives CAN frames can keep statistics and the last
frames in RAM, where a debug probe reads them. The `can` feature of
[`verlet-firmware`](../crates/verlet-firmware) declares that storage and
writes it. This page covers the firmware API and the RAM format.
[can.md](can.md) covers the host.

The observer has been tested on the host and in linked Arm images. It has not
run on a board, and no receive timing has been measured.

- It copies what the application passes to it. It touches no controller,
  installs no interrupt handler and sends nothing.
- It uses loads, stores and barriers. It never waits, allocates or masks
  interrupts, and it needs no compare-and-swap, so it builds for Cortex-M0.
- It adds no dependency. A HAL's types are converted in the application.

## Declare an observer

```toml
verlet-firmware = { version = "=0.1.0-alpha.2", features = ["can"] }
```

```rust
use verlet_firmware::can;

can::observer! {
    /// Complete classic frames.
    static CHASSIS: "chassis.can", capacity = 64, payload = 8, instance = FDCAN1;
    /// Statistics only.
    static GIMBAL: "gimbal.can", capacity = 0, payload = 0;
}
```

Pass `-Tverlet.x` to the linker as for [every declaration](firmware-sdk.md#link-the-declarations).

- The ID is a [capability ID](firmware-sdk.md#ids-and-scalar-types). Do not
  extend it with a dot in another ID: `chassis.can` and `chassis.can.frames`
  conflict. The build fails if an image declares an observer ID twice.
- `instance` is optional. Write it as the reference manual does, such as
  `FDCAN1` or `CAN1`.
- A declared observer stays in the image even if no code uses it.

| `capacity` | `payload` | What each slot keeps | Bytes per slot |
| --- | --- | --- | --- |
| 0 | 0 | No slots. Statistics only | |
| 1 to 4096, a power of two | 0 | Time, identifier, DLC, flags | 20 |
| same | 8 | Also the first 8 data bytes. Complete for classic frames | 28 |
| same | 64 | Also every data byte of a CAN FD frame | 84 |

A capture with a short payload keeps the first bytes of a longer frame. The
DLC still gives the real length, so a reader can tell that bytes are missing.

Choose the capacity from the time between two host reads. The shortest
8-byte standard frame takes 111 bits. On a saturated 1 Mbit/s bus, 64 slots
hold about 7 ms. A slower reader sees gaps, and the statistics stay complete.

## Record from the receive path

```rust
use verlet_firmware::can::{Fd, Frame, FrameError, Id};

fn on_frame(now_us: u64, id: u16, data: &[u8]) -> Result<(), FrameError> {
    CHASSIS.record(now_us, &Frame::classic(Id::Standard(id), data)?);
    Ok(())
}
```

Call `record` where the application already holds the frame. That can be its
own interrupt handler or its receive task. The
[motor example](../crates/verlet-firmware/examples/motor/src/can.rs) shows an
interrupt that records one frame in three capture modes.

| Constructor | Frame |
| --- | --- |
| `Frame::classic(id, data)` | Classic data frame, 0 to 8 bytes |
| `Frame::remote(id, dlc)` | Classic remote frame. A DLC and no data |
| `Frame::fd(id, data, Fd { brs, esi })` | CAN FD frame, 0 to 8, 12, 16, 20, 24, 32, 48 or 64 bytes |

- Take the format from each frame. A controller with CAN FD enabled still
  receives classic frames.
- `esi: None` means that the driver does not report the bit. The host then
  shows it as unknown and not as zero.
- A classic frame can carry a DLC of 9 to 15 with 8 bytes. If the driver
  gives the raw DLC, pass it with `with_dlc`. Otherwise the DLC is derived
  from the length.
- A constructor returns `FrameError` for an identifier, length or DLC that
  cannot occur. Such a frame is neither recorded nor counted.

`now_us` is a `u64` on one target clock. The observer stores it unchanged and
does not require it to increase.

### One writer

Call all methods of one observer from one context. If an interrupt records
and a task reports drops, mask that interrupt around the task's call. Two
unprotected writers are memory safe. They can lose counts, and a reader can
accept a mix of two updates.

## Count loss and errors

| Method | Counts | Call it when |
| --- | --- | --- |
| `report_error()` | Errors the driver returned | The driver's receive call fails |
| `report_fifo_loss()` | Reports of a full hardware FIFO | The controller's message lost flag was set, once each time you clear it |
| `report_queue_drops(n)` | Frames a software queue lost | A queue refuses or discards `n` frames |

The observer infers none of these. A count of zero means that nobody reported
anything. One FIFO report can stand for many lost frames. If a driver drops
frames without telling the application, no counter shows it.

`WRAPS` counts slots replaced by later frames. That is normal operation of a
full ring. Only the host knows whether it had read a slot before.

## Record on the host

After attaching the image, run
`verlet can chassis.can --session "$session" --background -o chassis.mcap`.
The daemon keeps reading after the command exits.
Use [recording jobs](recording.md#record-a-can-observer) to check progress
or stop the writer. The file preserves partial payloads and loss reports.
A statistics-only observer supplies counters without frames.

## Expose the counters as signals

The counters are words of a static, so [`signals!`](firmware-sdk.md#name-an-existing-field)
can name them. This adds metadata and no storage or code. With the `stm32`
feature, [`peripherals!`](stm32.md#firmware-declarations) links them to the
controller.

```rust
verlet_firmware::signals! {
    "chassis.can_rx.frames": u32 = CHASSIS.header.rx_lo;
    "chassis.can_rx.errors": u32 = CHASSIS.header.errors;
    "chassis.can_rx.fifo_loss": u32 = CHASSIS.header.fifo_loss;
    "chassis.can_rx.queue_drops": u32 = CHASSIS.header.queue_drops;
}

verlet_firmware::stm32::peripherals! {
    FDCAN1 { frames: "chassis.can_rx.frames", errors: "chassis.can_rx.errors" }
}
```

Other fields are `bytes_lo` and `wraps`. Each signal is read alone, and
`frames` wraps after 2^32.

## Embassy on an STM32H723

[`h723-can`](../crates/verlet-embassy/examples/h723-usart/src/can/main.rs)
receives from FDCAN1 with `embassy-stm32` 0.6.0. It uses the HAL as published
and adds no interrupt handler. Build it from its directory.

```sh
cd crates/verlet-embassy/examples/h723-usart
cargo build --release --locked --features can --bin h723-can
# target/thumbv7em-none-eabihf/release/h723-can
verlet --elf target/thumbv7em-none-eabihf/release/h723-can --chip STM32H723VG capabilities --check
```

[`observe`](../crates/verlet-embassy/examples/h723-usart/src/can/observe.rs)
takes the result of `read_fd()`, records it and returns the same value. The
receive task then puts the frame in the application's queue and reports a
drop if the queue is full. The file has no HAL types and host tests cover it.

What this HAL version does decides what the counters can mean.

- `read()` cannot return a CAN FD frame longer than 8 bytes. The HAL removes
  it from the FIFO and reports nothing. Use `read_fd()`, which returns
  classic and CAN FD frames.
- The HAL reports no ESI, and a classic DLC above 8 arrives as 8.
- The HAL never reads the message lost flags, and each FIFO holds three
  frames. The example reads and clears `RF0L` and `RF1L` after each receive,
  through the HAL's `unstable-pac` feature. A loss is reported with the next
  receive.
- With `buffered` and `buffered_fd`, the HAL's interrupt drops frames when
  its channel is full and reports nothing. The example does not use them.
  With them, `QUEUE_DROPS` cannot include those frames.
- `errors` counts the errors that `read_fd()` returned. The HAL checks the
  last error code only while a receive polls, so this is not the number of
  error frames on the bus.
- With CAN FD bit rates set, the timestamp is the time the task took the
  frame from the FIFO. It is later than the frame on the bus.

The image runs in bus monitoring mode and never drives the bus. Set `HSE` to
the board's crystal and change the pins before use.

## Memory

Place the observer in RAM that the probe sees in store order. That is tightly
coupled memory, a non-cacheable region, or any RAM while the data cache is
off. A write-back cache writes lines back in any order. The guards then no
longer protect a reader, and it can accept a mix of old and new words. The
barriers order the stores of the core and do not clean a cache. See
[scalar mirrors on Cortex-M7](probe-rs.md#scalar-mirrors-on-cortex-m7).

The initial value holds the magic number, so the static sits in `.data` and
takes its full size in flash as well as RAM. To save the flash, or to use
RAM that startup does not initialize, place it in a `NOLOAD` section and call
`init` once at boot before any other use.

```rust
can::observer! {
    #[unsafe(link_section = ".axi")]
    static CHASSIS: "chassis.can", capacity = 64, payload = 64;
}
// First thing in main:
CHASSIS.init();
```

Until `init` runs after a reset, a reader can find the values from before
the reset.

## Cost

| Observer | RAM | Stores per frame | Barriers per frame |
| --- | --- | --- | --- |
| Statistics only | 64 bytes | 6 | 2 |
| 64 slots, no payload | 1,344 bytes | 13 | 4 |
| 64 slots, 8 bytes | 1,856 bytes | 15 | 4 |
| 64 slots, 64 bytes | 5,440 bytes | 29 | 4 |

The store counts are for a full ring. A counter that carries into its high
word adds one. A report takes 3 stores and 2 barriers. All observers share one
copy of the receive code.

In the `h723-can` release image, the observer with 32 slots of 64 bytes adds
3,520 bytes of flash and 2,752 bytes of RAM. The flash is 2,752 bytes of
initial value and 768 bytes of code, which include the adapter and the FIFO
check. Rust 1.100.1 built it with `opt-level = "s"` and LTO. The metadata and
the signals leave the loadable image byte for byte the same.

## The ELF record

`verlet.x` collects one line per observer in the non-loadable section
`.verlet.ext`, next to the [STM32 records](stm32.md#elf-contract).

```json
{"domain":"can","v":1,"id":"chassis.can","instance":"FDCAN1","capacity":64,"payload":8}
```

`instance` is absent if the declaration has none. The record holds no
address. The observer is the symbol `verlet.can-v1.` followed by the ID, and
the symbol's size must match the capacity and payload.

## The RAM format, version 1

The observer is an array of aligned little-endian `u32` words. The constants
are in [`verlet_firmware::can::wire`](../crates/verlet-firmware/src/can/wire.rs).
The host never writes.

| Word | Constant | Content |
| --- | --- | --- |
| 0 | `MAGIC_WORD` | `VCN1`, `0x314e4356` |
| 1 | `CAPACITY` | Slots |
| 2 | `PAYLOAD` | Payload bytes per slot |
| 3 | `GUARD` | Odd during an update, even otherwise |
| 4, 5 | `RX_LO`, `RX_HI` | Valid frames received. Also the next sequence number |
| 6, 7 | `BYTES_LO`, `BYTES_HI` | Data bytes received in full, without remote frames |
| 8 | `ERRORS` | Driver errors reported |
| 9 | `FIFO_LOSS` | Hardware FIFO loss reports |
| 10 | `QUEUE_DROPS` | Frames reported lost by software queues |
| 11, 12 | `LAST_LO`, `LAST_HI` | Time of the last frame. Valid once a frame has arrived |
| 13 | `WRAPS` | Slots replaced |
| 14, 15 | | Reserved, zero |

Slots follow from word 16. Each has 5 words and `payload / 4` more. The frame
with sequence number `n`, counted from zero, is in slot `n % capacity`.

| Word | Constant | Content |
| --- | --- | --- |
| 0 | `SLOT_GUARD` | `(n + 1) * 2` as a wrapping `u32`, or one less during a write |
| 1, 2 | `TIME_LO`, `TIME_HI` | Receive time in target microseconds |
| 3 | `ID` | Raw 11-bit or 29-bit identifier |
| 4 | `FLAGS` | See below |
| 5 on | | Data bytes in order, padded with zeros |

| Bits of `FLAGS` | Constant | Meaning |
| --- | --- | --- |
| 0 to 3 | `DLC_MASK` | DLC |
| 4 | `EXTENDED` | 29-bit identifier |
| 5 | `RTR` | Remote frame |
| 6 | `FD` | CAN FD frame |
| 7 | `BRS` | Second bit rate used |
| 8 | `ESI` | Sender was error passive |
| 9 | `ESI_KNOWN` | The driver reported ESI. Without it, `ESI` is zero and means nothing |
| 10 to 31 | | Reserved, zero |

### Order of the stores

1. The slot guard becomes odd. A barrier follows.
2. The slot's words change. A barrier follows.
3. The slot guard becomes even.
4. The header guard becomes odd. A barrier follows.
5. The counters change. A barrier follows.
6. The header guard becomes even.

A report runs steps 4 to 6. The header covers a slot only after the slot is
complete. A reader accepts a block if its guard was even and the same before
and after the copy. It also checks that a slot's guard belongs to the
sequence number it wanted. Zero is a valid guard, because both guards wrap.

Every counter wraps. A slot guard repeats after 2^31 frames. A reset returns
the counters to zero. A reader sees that only if a counter is lower than
before. Enough new traffic between two reads hides it. A
[boot ID](firmware-identity.md) detects every reset.

## Tests

```sh
cargo test -p verlet-firmware --features can,stm32
cargo test -p verlet-embassy --test can
cargo check -p verlet-firmware --features can --target thumbv6m-none-eabi
```

The first command also reads
[`can.elf`](../crates/verlet-firmware/tests/fixtures/can.elf), a linked image
with one observer for each capture mode. Rebuild it and the other images with
`crates/verlet-firmware/tests/fixtures/generate.sh`.
