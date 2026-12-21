# Declare and publish signals from Rust firmware

`verlet-firmware` is a `no_std` crate with no dependencies. It describes scalar
capabilities in the ELF and publishes chosen values through RAM, where a debug
probe can read them. There is no registration call, runtime catalog, transport
or write path. The crate assumes no chip, board or runtime.

This is a first prototype. The [full proposal](firmware.md) also covers records,
procedures and runtime connections.

## Declare a capability

```rust
verlet_firmware::capabilities! {
    // Described in the ELF only.
    "motor.current": f32 {
        roles: [signal],
        unit: "A",
        operations: [read, subscribe],
    }
    // Also published through RAM.
    "motor.speed": f32 {
        roles: [signal],
        unit: "rad/s",
        operations: [read, subscribe],
        mirror: static SPEED [read, subscribe],
    }
}

fn control_step(speed: f32) {
    SPEED.publish(speed);
}
```

`operations` lists what the capability means to support. The list after a
mirror's name selects the operations that mirror exposes. Declaring an
operation exposes nothing. `motor.current` has no live route until some
other binding provides one.

The type is `bool`, `f32` or an 8-, 16- or 32-bit integer. The host cannot
infer a 64-bit value from one transfer, so the crate leaves those out.

The compiler rejects a malformed ID or unit, an aliased type, an unknown role or
operation, and a mirror that exposes `write` or an undeclared operation.
A bare-metal image that declares one ID twice does not build.

## Link the declarations

Add `verlet.x` after your main linker script. The crate puts the file on the
linker search path.

```rust
// build.rs
fn main() {
    println!("cargo::rustc-link-arg-bins=-Tverlet.x");
}
```

The script marks `.verlet` as non-loadable. Without it, the linker places the
descriptions wherever your main script allows. In the example layout they
become a loadable segment. Check the section with `readelf -S`. The `A` flag must
be absent.

Each mirror sits in its own `.bss.verlet.<id>` input section. A script that
collects `.bss.*` places it in ordinary zeroed RAM. To choose a region such as
DTCM, collect `.bss.verlet.*` there first. Your startup code must then zero that
region before the first `publish`. On a core with a data cache, put mirrors in
memory the cache does not cover. See [scalar mirrors on Cortex-M7](probe-rs.md#scalar-mirrors-on-cortex-m7).

## Find a mirror from the host

The existing [ELF discovery](elf.md) finds each mirror by its symbol,
`verlet.<id>`. The slot keeps its native type in the debug information,
so `--as` is not needed.

```sh
ELF=crates/verlet-firmware/tests/fixtures/motor.elf
cargo run -- --elf "$ELF" symbols --members motor::SPEED
cargo run -- --elf "$ELF" symbols --linkage verlet.motor.speed --member __0.value
```

For a board, pass the same symbol and member to `read` or `watch` with your
[attachment options](guide.md#read-and-watch-a-board). Supply `--unit` yourself.
`__0.value` is the path through the mirror's storage in debug information
from the pinned compiler. Search with `--members` after a compiler change.

Verlet does not read `.verlet` yet. The CLI and desktop therefore show neither
the declared unit, roles and operations nor capabilities without a mirror. They
also do not enforce exposure. `watch` can poll `motor.kp` even though its mirror
exposes only `read`. The probe route is read only, so no declaration makes
the host write.

## What it costs

A declaration and a mirror have different costs.

| Item | Flash | RAM | Work when it runs |
| --- | --- | --- | --- |
| Declaration, with `verlet.x` | 0 | 0 | None |
| Mirror | The code for each `publish` call | `size_of::<T>()` plus alignment padding | One relaxed atomic store per call |

A mirror also keeps its published value alive, so the compiler may have to
compute or move a value it would otherwise discard. The slot stays in RAM
even if no code publishes to it.

The [motor example](../crates/verlet-firmware/examples/motor/src/main.rs)
declares five capabilities and mirrors three of them. These are the loadable bytes
for `thumbv7em-none-eabihf` with Rust 1.100.1, `opt-level = "s"` and fat LTO.

| Image | Flash | RAM | `.verlet` in the ELF file |
| --- | --- | --- | --- |
| No capabilities | 50 B | 0 B | 0 B |
| Two declarations | 50 B | 0 B | 206 B |
| Two declarations and three mirrors | 106 B | 12 B | 724 B |

The first two images load identical bytes. The three mirrors add 56 bytes of
code, which includes the comparison that computes `motor.saturated`. Two `f32`
slots and one `bool` use 9 bytes of RAM plus 3 of padding. No execution time
has been measured on hardware.

## What a mirror guarantees

- Each value is whole. One store writes it and one bus transfer reads it.
- The last store wins. A poll can miss values between two reads.
- Mirrors are independent. A host can see a new speed beside an old gain.
- A slot starts at zero. The host cannot tell that from a published zero.
- The host stamps the time when it reads. The slot carries no source time.

Interrupts and threads can publish to the same mirror without a lock.

## Parameters

Mirror the active value of a parameter to show it to clients.

```rust
verlet_firmware::capabilities! {
    "motor.kp": f32 {
        roles: [parameter],
        operations: [read, write],
        mirror: static KP [read],
    }
}
```

Publish the gain that the control loop used, after applying it. Changing the
slot from a debugger changes the display and leaves the controller alone.

A write needs a firmware handler that can validate and refuse it. That
requires a runtime connection with these steps.

1. The host submits a complete value to a bounded request queue.
2. The control task takes the request at a tick boundary, checks it and
   applies or rejects it.
3. The firmware replies with the outcome through space reserved for replies.
4. The next `publish` shows the active value.

## Coherent snapshots

This part is a design. Several mirrors never form a snapshot, so a record
needs one slot with a sequence number.

```rust
#[repr(C)]
struct Snapshot<T> {
    sequence: AtomicU32, // 0: never published, odd: write in progress
    value: UnsafeCell<T>,
}
```

One writer publishes a snapshot.

1. Store the next odd sequence, then issue a release fence.
2. Store the payload as relaxed atomic words.
3. Store the next even sequence with release ordering. Skip 0 on wraparound.

The host reads the sequence, the payload and the sequence again. It accepts
the payload if both sequences are equal, even and nonzero. Otherwise it retries
a fixed number of times, then reports a gap. A payload that takes longer to
read than the publishing period may never succeed, so the host needs to report
that limit. The slot must be uncached, and the design needs a bench test of the
order in which the probe's transfers see the stores.

Three pieces are missing. The host's `MemoryRead` describes a single scalar.
The declaration format has no record type. The sampler has no retry rule.
The crate leaves `Snapshot` out until a host can read it correctly.

## The `.verlet` section

The section holds one UTF-8 JSON object per line, in any order. This is version 1.

```json
{"v":1,"id":"motor.kp","type":"f32","roles":["parameter","signal"],"operations":["read","write"],"mirror":{"symbol":"verlet.motor.kp","operations":["read"]}}
```

`unit` and `mirror` are optional. `type` applies to every operation and uses the
names of the [host's scalar types](types.md#schema-and-identity). A host reader should

- bound the section size, line length and entry count, and report an unknown
  `v` instead of guessing
- parse IDs, roles and units with the host's own types
- resolve `mirror.symbol` by exact linkage and require its debug type to equal
  `type`
- offer bindings only for the operations listed under `mirror`
- keep every other declaration visible as unavailable.

## Check a change

The tests read checked-in images of the motor example, so they run without an
Arm target. After changing the crate or the example, rebuild the images
and run the tests.

```sh
rustup target add thumbv7em-none-eabihf
sh crates/verlet-firmware/tests/fixtures/generate.sh
cargo test -p verlet-firmware
```

CI does not rebuild the images. The example's linker script is for offline
inspection and has no vector table or startup code. The images have never run
on a board.
