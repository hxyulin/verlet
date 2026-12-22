# Declare and publish signals from Rust firmware

`verlet-firmware` is a `no_std` crate with no dependencies. It describes scalar
capabilities in the ELF and publishes chosen values through RAM, where a debug
probe can read them. It also holds [writable parameters](#accept-a-write-on-the-control-tick)
and the slots that carry a write request to the control tick and its reply
back. For a single debug probe, use the [SWD mailbox](#write-over-swd).
The crate assumes no chip, board or runtime.

Use [`signals!` for an existing field or `watch!` for an expression](signal-declarations.md).
Both expose read and subscribe. For one-off live inspection use [Symbols](elf.md)
with the matching ELF, even if the firmware has no SDK dependency.
The [full proposal](firmware.md) also covers records, procedures and runtime connections.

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

## Find signals from the host

Inspect the catalog without a probe. The motor example declares five
capabilities. Three publish values into RAM.

```sh
ELF=crates/verlet-firmware/tests/fixtures/motor.elf
cargo run -- --elf "$ELF" capabilities --catalog --json
cargo run -- --elf "$ELF" --chip STM32H723VG capabilities
```

`--catalog` lists every signature without bindings. Omit it to see which
operations have a mirror. Without a chip, their RAM status is `unknown`.
A chip checks addresses against its memory map. Neither proves that the
board runs this build.

The checked-in example is for offline inspection. For a live read, set
`ELF` to the image running on your board and supply its
[probe options](guide.md#read-and-watch-a-board). If it publishes these
IDs, the host resolves the fields and keeps their types, units and roles.

```sh
cargo run -- --elf "$ELF" --chip "$CHIP" --probe "$PROBE" read motor.kp --json
cargo run -- --elf "$ELF" --chip "$CHIP" --probe "$PROBE" watch motor.speed --rate 50 --count 10 --jsonl
```

In the desktop connection dialog choose **Load SDK signals**. The live
catalog starts with only the published operations and no active watches.
`motor.kp` appears read-only in **Parameters**. Its declaration includes
`write`, but the mirror publishes only `read`. The speed mirror also allows
`subscribe`. The polling ceiling is a host limit.

Rust callers use `ElfIndex::firmware()` for the complete catalog,
`FirmwareCapability::read_binding()` for the source and resolved physical path,
and `FirmwareCapability::probe_entry()` for the live subset. Pass entries to
`ProbeMemory::layout_entries`. The [raw symbol browser](elf.md) remains
available for inspecting storage separately, including on legacy images.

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
has been measured on hardware. [Parameters](#what-a-parameter-costs) have
their own numbers.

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

### Accept a write on the control tick

A `Parameter` holds a scalar that the control loop reads and a request can
replace. An `Exchange` carries each request from a transport context to the
control tick and its reply back.

```rust
use verlet_firmware::{Exchange, Parameter, Request};

// Startup.
let mut kp = Parameter::new(0.5_f32).limits(0.0, 100.0);
let mut exchange = Exchange::<4>::new();
let (writer, kp) = kp.split();
let (mut client, mut control) = exchange.split([writer]);

// Transport context: a complete value and the revision it replaces.
let revision = kp.state().unwrap().revision;
client.submit(Request::new(7, 0, 1.8_f32, revision)).unwrap();

// Control context, at the start of tick 42 and before the control step.
let decided = control.service(42);
KP.publish(kp.get());

// Transport context again.
let reply = client.take();
```

1. `submit` puts a complete value in one of the exchange's `N` slots, or
   refuses it at once. A request names its parameter by `handle`, the index
   in the array given to `Exchange::split`.
2. `service` decides the oldest waiting request and writes the reply into
   the same slot. It handles one request per call.
3. `take` returns replies in request order and frees their slots.
4. The next `publish` shows the active value.

Firmware code or a test calls `submit`. The `capabilities!` macro does not
create a `Parameter`. [Debugger edits](parameter-tuning.md#edit-a-scalar-in-ram)
bypass this queue. SDK mirrors remain read-only.

### Who owns what

Both `split` calls take `&mut`, and the borrow lasts as long as the handles.
The compiler therefore rejects a second writer for a parameter and a second
client or control handle for an exchange. A `Writer` cannot be copied and
moves into one `Control`, so two control handles never change one parameter.
A `Reader` can be copied to any context.

Each call to `Exchange::split` starts an empty queue. A handle index can
refer to a different parameter in the new table. Finish pending requests and
take any replies you need before dropping the old handles. Splitting a
`Parameter` again preserves its active value, revision and tick.

| Handle | Context | Can do |
| --- | --- | --- |
| `Client` | One transport context | `submit`, `take` |
| `Control` | The control tick | `service`, which alone changes its parameters |
| `Reader` | Any | `get`, `state` |

The storage needs one `&mut` borrow that lasts for the whole run. Use a
local in a `main` that never returns, a resource of your runtime or a static
cell. The crate cannot claim a plain `static` once, because that needs a
compare-and-swap that some targets lack.

### What a request can come back as

A request carries an ID, a handle, the value and the revision it expects to
replace. The expected revision is required. There is no unconditional write.

| Result | What happened | Host result |
| --- | --- | --- |
| `SubmitError::Duplicate` | A request with this ID is waiting or its reply is untaken. That request stands. | No second dispatch |
| `SubmitError::Full` | All `N` slots hold a waiting request or an untaken reply. The control tick never saw this one. | Not dispatched |
| Reply `Ok(())` | The value is active from the reply's tick. The revision rose by one. | Acknowledged |
| `Reject::UnknownHandle` | The control handle has no parameter at that index. | `rejected` |
| `Reject::Invalid` | The word is no value of the parameter's type, or the float is infinite or NaN. | `rejected` |
| `Reject::OutOfRange` | The value is outside the parameter's limits. Both ends are allowed. | `rejected` |
| `Reject::Stale` | The parameter is at another revision than the request expected. | `rejected` |
| `Reject::Refused` | The application's `check` function returned false. | `rejected` |

The control tick checks in the table's order and the first failure decides. A
rejection changes neither the value, the revision nor the tick. For a known
handle, the reply carries the active value and revision after the decision.
`Reply::value` returns `None` for an unknown handle. The host has
no binding for the exchange yet.
[A test](../crates/verlet-firmware/tests/host_semantics.rs) runs these outcomes
through a mock target's write handler and checks the host's
[result codes](failures.md#rust-api).

### What a parameter guarantees

- Accepting a request reserves the slot for its reply. At most `N` requests
  are waiting or untaken, and no reply is dropped or overwritten. With `N`
  of zero, every `submit` is `Full`.
- `service` decides one request per call, however many wait. A request is
  decided within `N` calls after `submit` accepted it.
- A value changes only inside `service`. Call it in the context that runs
  the control step and before the step. The step then sees one value from
  start to end, and the reply's tick is the first tick that used it.
- `get` is one load and returns a whole value. `state` returns the value,
  its revision and the tick that applied it, all from the same write. It
  returns `None` if it interrupted a write, or if writes kept landing during
  four attempts.
- The revision counts accepted writes from 0 and wraps after `u32::MAX`. A
  request that waits through exactly 2^32 writes matches again.
- The tick is the number the application passes to `service`. The crate
  records it, never compares it and gives it no unit.
- A float that is infinite or NaN is invalid with or without limits. Nothing
  checks the default. Limits with `min` above `max`, or a NaN end, reject
  every request.
- An ID counts as a duplicate only while its request or reply is in a slot.
  After `take`, the same ID is a new request. If the first one was applied,
  the resend expects an old revision and comes back `Stale`.

### What it does not do

- One request replaces one scalar. Two parameters change on two requests,
  so a control step can run with a new `kp` and an old `ki`. A pair that must
  change together needs a record, which this crate does not have.
- A handle carries no type. A value of the wrong type is rejected only if
  its word is invalid for the parameter's type.
- All state is RAM. After a reset the parameter is back at its default and
  revision 0, and waiting requests are gone without a reply. A request that
  expects revision 0 then applies to the default. There is no boot ID to
  tell the two runs apart.
- One `Client` means one producer. Several producers need their own lock
  around it.
- A probe cannot read a reply or a parameter's revision as one unit. See
  [coherent snapshots](#coherent-snapshots).

### What a parameter costs

These are measured for `thumbv7em-none-eabihf` with Rust 1.100.1,
`opt-level = "s"` and fat LTO. The [motor example](../crates/verlet-firmware/examples/motor/src/main.rs)
with its `parameters` feature has one `f32` parameter and a four-slot
exchange. The feature adds 864 loadable bytes to the image with three
mirrors. The flash address span grows by 866 bytes including alignment.
The caller supplies 148 bytes of storage, so the example adds no static RAM.

| Code | Flash |
| --- | --- |
| `service`, then `get` | 164 B |
| The `f32` decision that `service` calls | 164 B |
| `submit` | 142 B |
| `take` | 126 B |
| `state` | 96 B |
| The store sequence of an accepted write | 82 B |
| Both `split` calls | 74 B |
| Dispatch table for `f32` | 16 B |

| Storage | RAM |
| --- | --- |
| `Exchange<4>` | 92 B, 12 plus 20 per slot |
| `Parameter<f32>` | 36 B |
| `Client`, `Control` with one parameter, `Reader` | 20 B together |

The example asserts the RAM sizes when it builds, and a test asserts the
flash difference between the checked-in images.

Not measured:

- Execution time and stack use. Nothing has run on a board.
- A second scalar type. It needs its own decision code and dispatch table.
  The `f32` pair is 180 bytes.
- A `Parameter` in a static with a nonzero default. Its 36 bytes then also
  sit in flash as initial data.
- Other optimization levels, cores and compiler versions.

The decision is called through a table, so a parameter of a type already in
use adds no code. A second `f32` parameter adds 36 bytes of RAM and 8 bytes
to its `Control`.

## Write over SWD

Use the v2 mailbox for [build matching and reset detection](firmware-identity.md).
Link with `-Tverlet.x -Tverlet-identity.x --build-id=sha1` after the board
linker script. The identity script places the GNU note in `FLASH` after
`.rodata`. Keep the note in the binary you flash. Supply a fresh nonzero
boot ID on every start, or zero to publish values read-only.

```rust
use verlet_firmware::{swd::Bounds, swd_parameters};

swd_parameters! {
    static PORT, IDENTITY;
    fn start(boot_id: u64, initial: f32);
    KP: "motor.kp" => initial, Bounds::Range(0.0, 2.0);
}

let mut kp = 1.0;
let mut control = start(boot_id, kp);
// Run every control tick, including idle ticks.
control.service(tick, |_, value| kp = value);
```

The SDK copies the build ID into a 36-byte RAM block and advances a
heartbeat on each service call. The 44-byte mailbox includes the expected
boot ID. Firmware rejects a stale boot before installing the value. The
slots and bounds have the same layout as v1.

### Legacy v1 mailbox

Use one mailbox per firmware image and one probe owner. This path accepts
`f32` parameters on targets with 32-bit compare-and-swap. Place the mailbox
and slots in non-cacheable, probe-visible RAM. Startup must initialize both
`.data` and `.bss`. Link the declarations and retain DWARF as for mirrors.

```rust
use verlet_firmware::{swd::Bounds, swd_parameters};

swd_parameters! {
    static PORT;
    fn start(initial: f32);
    KP: "motor.kp" => initial, Bounds::Range(0.0, 2.0);
}

let mut kp = 1.0;
let mut control = start(kp);
// At the start of each tick, before using kp:
control.service(tick, |_, value| kp = value);
```

Call the generated initializer once. Initial values can come from the running
controller. Bounds are constant expressions. The macro uses the same expression
to generate the firmware check and the write descriptor in the ELF.
`Bounds::Range` includes both endpoints. Use `Bounds::Either(-1.0, 1.0)` for
a sign that must never pass through zero. Both values must be finite.

For a runtime-only check, omit the initializer and declare the slot as
`KP: "motor.kp";`. Pass the slot and a `Parameter` to `swd::Control::new`.
This form leaves host limits unspecified. The target still runs its checks.

The callback receives the entry index and accepted value. Install that value
in the corresponding controller field before returning. Keep that field under
the control task's sole ownership. A raw debugger store to the underlying
field would leave the SDK's view stale.

The host uses [checked writes](parameter-tuning.md#edit-an-sdk-parameter).
The SWD mailbox holds one outstanding request. It uses the same validation
as `Exchange` without a second queue.

1. The probe checks the ready marker and requires equal submit and reply
   numbers. It reads the active value, revision and ID selector from the slot.
2. The probe writes the selector, expected value bits, revision and new value
   to the mailbox. It flushes a new nonzero submit number last.
3. On the next tick, firmware checks the selector, exact old bits, revision,
   finite value, limits and optional predicate. On success it calls the
   installer and publishes the new active value and revision. It returns a
   status and tick, then acknowledges the submit number last.
4. The worker checks the reply and reads the mirror back after acceptance.
   An idle tick costs two atomic loads. A pending edit scans at most the
   number of declared slots. The mailbox takes 36 bytes and each published
   slot takes 12 bytes, plus the controller's parameter state and code.

A host waits up to 100 ms for the acknowledgement between probe transfers.
That wait occupies the probe worker and may delay watches. A timeout leaves
the outcome unknown. No request is retried or overwritten. A paused board
can still apply it when it resumes. There is no boot ID, persistent storage
or proof of the running image. Recheck the image and values after a reset.
The revision protects the interval from submission to the tick. A value that
changed and returned to its original bits before submission looks unchanged.

## Coherent snapshots

A `Parameter` uses this protocol inside the crate for its value, revision and
tick, where firmware both writes and reads. The rest of this part is a design
for a slot that a probe reads. Several mirrors never form a snapshot, so a
record needs one slot with a sequence number.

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
The crate keeps its `Snapshot` private until a host can read it correctly.

## The `.verlet` section

The section holds one UTF-8 JSON object per line, in any order. A version 1
row can declare a write operation without providing a route for it.

```json
{"v":1,"id":"motor.kp","type":"f32","roles":["parameter","signal"],"operations":["read","write"],"mirror":{"symbol":"verlet.motor.kp","operations":["read"]}}
```

`unit` and `mirror` are optional. `type` applies to every operation and uses the
names of the [host's scalar types](types.md#schema-and-identity). The host accepts
up to 4 MiB, 4,096 entries and 16 KiB per line. It validates IDs, roles, units and
operation sets. Each mirror must resolve by exact linkage to one direct
scalar of the declared type, size and address. An unsupported version,
a duplicate ID or inconsistent evidence rejects the SDK catalog as a
whole. Raw ELF inspection still works independently.

A version 2 row adds `"swd":"verlet.swd-v1"` for an explicitly writable
`f32` parameter. Its mirror still exposes only read operations. The host
checks the mailbox size and alignment and the slot's three DWARF fields
(`active`, `revision`, `key`). It rejects overlapping storage and duplicate
selectors. The selector is the 32-bit FNV-1a of the ID, with zero mapped to
one. It identifies a slot within the image. It cannot authenticate the board.

A version 3 row requires `"swd":"verlet.swd-v2"`, the larger mailbox
and a validated `verlet.identity-v1` publication. An identity-enabled
image cannot fall back to v1 writes.

The optional `limits` object on a version 2 or 3 row contains one pair of unsigned
32-bit integers under `range_bits` or `either_bits`. Each word holds the exact
IEEE 754 bits of an `f32`. For example, `{"limits":{"range_bits":[0,1073741824]}}`
allows values from zero through two. The host rejects reversed ranges, duplicate
alternatives and non-finite bounds. Limits apply only to the write input.
Older rows without limits still load. Hosts that predate the field reject
unrecognized metadata, so update the host before loading a new ELF.

## Check a change

The tests read checked-in images of the motor example, so they run without an
Arm target. After changing the crate or the example, rebuild the images
and run the tests.

```sh
rustup target add thumbv7em-none-eabihf
sh crates/verlet-firmware/tests/fixtures/generate.sh
cargo test -p verlet-firmware
```

The script builds five images covering the baseline, declarations, mirrors,
a parameter queue and SWD. Linux CI checks the SDK on Cortex-M0, rebuilds the images
for Cortex-M7 and runs the round-trip tests against those fresh images.
The tests compare loadable segments and declarations. Debug symbols can
vary across builds. These offline images have no vector table or startup code.
