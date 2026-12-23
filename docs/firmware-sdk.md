# Declare signals and parameters from Rust firmware

`verlet-firmware` is a `no_std` crate with no dependencies by default. It gives values
in firmware stable IDs, types and units. A debug probe reads them through
the matching ELF. The crate assumes no chip, board or runtime.

To serve values over a serial port, add a
[runtime catalog](firmware-runtime.md#implementation-status) with `expose!`.
Only explicitly listed operations are available over the link. Use the
[Embassy adapter](../crates/verlet-embassy/src/lib.rs) or drive the byte
port yourself. The serial path supports reads and subscriptions.

For task timing, see the [Embassy adapter](../crates/verlet-embassy/README.md).
Executor hooks observe ordinary Embassy tasks. The optional `#[verlet::task]`
attribute adds a name and timing hints. Both paths use the same
[execution events](../crates/verlet-trace/README.md). The board sends no
task event on its own. A host takes them in batches over the serial link
once the firmware puts its profiler in `Config::trace`.

Start with three macros. Each one binds every operation it declares, so the
host can use what it lists.

| You have | Use | Host operations | Work on the target |
| --- | --- | --- | --- |
| A field the firmware already stores | [`signals!`](#name-an-existing-field) | read, subscribe | None. ELF metadata only |
| A value at one line of code | [`watch!`](#capture-an-expression) | read, subscribe | One scalar slot and one atomic store |
| An `f32` the control tick lets a probe replace | [`swd_parameters!`](#write-over-swd) | read, subscribe, write | One mailbox, 12 bytes per parameter, two atomic loads per idle tick |

```rust
use core::sync::atomic::{AtomicU32, Ordering};

static TICKS: AtomicU32 = AtomicU32::new(0);

verlet_firmware::signals! {
    "loop.ticks": u32 = TICKS;
}

verlet_firmware::swd_parameters! {
    static PORT;
    fn start(initial: f32);
    KP: "motor.kp": f32 = initial, range = 0.0..=2.0, unit = "A/(rad/s)";
}

fn control_task(target: f32, measured: impl Fn() -> f32) -> ! {
    let mut kp = 0.5;
    let mut control = start(kp);
    loop {
        let tick = TICKS.fetch_add(1, Ordering::Relaxed);
        control.service(tick, |_, value| kp = value);
        let error = verlet_firmware::watch!(
            "motor.error": f32 = target - measured(), unit = "rad/s"
        );
        drive(kp * error);
    }
}
```

All three rows share one shape: an ID, a scalar type, `=` and a source,
then options such as `unit = "rad/s"`.

For one-off live inspection use [Symbols](elf.md) with the matching ELF,
even if the firmware has no SDK dependency. [`capabilities!`](#the-long-form)
is the longer form for a slot published from several places.
[`exchange`](#carry-requests-over-your-own-transport) carries checked
writes over a transport of your own. The [full proposal](firmware.md) also
covers records, procedures and runtime connections.

## IDs and scalar types

An ID uses ASCII letters, digits, `_`, `-` and `.`. Dots separate segments,
and no segment is empty. The ID becomes part of a symbol name
(`verlet.<id>`) and a section name, so other bytes fail the build.

One ID cannot extend another with a dot. An image that declares `motor`
cannot also declare `motor.kp`. Rename the first to `motor.state`, for
example. Each macro call checks its own rows at compile time. The host
checks the whole image and rejects the SDK catalog on a conflict, naming
both IDs. A bare-metal image that declares one ID twice does not link.
IDs from other providers keep the [general rules](capabilities.md).

A value is `bool`, `f32`, or an 8-, 16- or 32-bit integer, written by its
built-in name. The host reads one value in one aligned transfer of at most
32 bits. Publish enums as integer tags. The crate has no `u64`, `i64`, `f64`, `usize`, array or
record values. Declare array elements one by one. An `swd_parameters!` row
is `f32` only.

The compiler rejects a malformed ID or unit, an aliased type, an unknown
role or operation, and a mirror that binds `write` or an undeclared
operation.

### Enum signals

Enable the SDK's `derive` feature to get names from a fieldless Rust enum.
Use the enum's integer representation in `watch!` or `signals!`. Bind the
table to the same signal ID with `variants!`.

```rust
#[derive(verlet_firmware::Variants)]
#[repr(i8)]
enum Mode {
    Fault = -1,
    Idle,
    Tracking = 1 << 2,
}

verlet_firmware::variants! { "drive.mode": Mode }

fn publish(mode: Mode) {
    verlet_firmware::watch!("drive.mode": i8 = mode as i8);
}
```

Rust computes the discriminants, including implicit values and constant
expressions. The example displays `Tracking (4)`. Multiple signals can
use the same enum. The derive requires `repr(i8)`, `repr(u8)`, `repr(i16)`,
`repr(u16)`, `repr(i32)` or `repr(u32)`. For a payload enum, publish a
separate integer tag with a `match`. If you rename the SDK dependency,
add `#[verlet(crate = my_sdk)]` to the enum.

For integer codes from C, C++ or an external protocol, declare the names
in Rust without the derive feature. This example labels an existing
`u8` signal. The first name for a tag wins, so 4 displays as `Tracking (4)`.
Tools can also read the alias `Active`.

```rust
verlet_firmware::variants! {
    "drive.status": u8, open { 0 => "Idle", 4 => "Tracking", 4 => "Active" }
}
```

- **Closed** means the list is exhaustive. An unlisted tag displays as
  `Invalid (7)`. This is the default for a derived enum.
- **Open** means the table lists known tags. An unlisted tag displays as
  `Unknown (7)`. Rust's `#[non_exhaustive]` selects this policy.

Override either default with `#[verlet(open)]` or `#[verlet(closed)]`.
Both policies preserve the original sample. The SDK never converts an
arbitrary integer into a Rust enum. Tables only label reads and subscriptions.

The host loads version 1 `variants` records from the non-loadable
`.verlet.ext` ELF section. It accepts 1 to 256 unique names of up to 128
UTF-8 bytes per table. All extension records together must fit in 64 KiB.
Check the linked image with `verlet --elf app.elf --chip STM32H723VG capabilities --check`.
A missing signal or type mismatch produces a diagnostic. The scalar remains
readable if its binding is valid. Without an explicit table, direct
fieldless enum signals can use [DWARF names](elf.md#enums-and-options)
as an open table.

The [CLI](types.md#host-output), watches, [States](states.md) and MCAP
replay use the table on the descriptor. Sample data stays integer. The
serial runtime catalog carries only the integer type. See the
[motor example](../crates/verlet-firmware/examples/motor/src/main.rs)
with the `variants` feature for both forms.

## Name an existing field

```rust
static CHASSIS: StaticCell<Chassis> = StaticCell::new();

verlet_firmware::signals! {
    "drive.fl.command": f32 = CHASSIS.watch.drive_current[0], unit = "A";
}
```

The right side selects storage. The macro never evaluates it, adds no RAM
and runs no code on the tick. The host resolves the path in the linked ELF,
so a field typo survives compilation. See
[direct signals](signal-declarations.md#give-an-existing-field-a-name) for
the path rules and what a direct read guarantees.

## Capture an expression

```rust
let limited = verlet_firmware::watch!(
    "drive.fl.limited": f32 = requested.clamp(-limit, limit), unit = "A"
);
```

`watch!` evaluates the expression once, stores it to a slot owned by that
line and returns the value. See
[automatic instrumentation](signal-declarations.md#capture-an-expression)
for loops, generics and skipped branches.

## Write over SWD

`swd_parameters!` declares one mailbox and its `f32` parameters. Use one
mailbox per firmware image and one probe owner. The target needs 32-bit
compare-and-swap. Place the mailbox and slots in non-cacheable,
probe-visible RAM. Startup must initialize both `.data` and `.bss`.

```rust
verlet_firmware::swd_parameters! {
    static PORT;
    fn start(initial: f32);
    KP: "motor.kp": f32 = initial, range = 0.0..=2.0, unit = "A/(rad/s)";
    SIGN: "motor.sign": f32 = 1.0, either = [-1.0, 1.0];
}

let mut kp = 1.0;
let mut sign = 1.0;
let mut control = start(kp);
// At the start of each tick, before using the values:
control.service(tick, |index, value| match index {
    0 => kp = value,
    _ => sign = value,
});
```

A row names its slot static, then follows the `signals!` shape: ID, `f32`,
`=`, the initial value, one rule and an optional unit.

- `range = min..=max` includes both ends.
- `either = [a, b]` allows exactly those two values. Use it for a sign that
  must never pass through zero.

A row states exactly one rule. Rules are constant expressions and must be
finite. The macro writes the rule into the ELF and checks every request
against it on the tick, so the host editor and firmware never disagree.

The macro generates the function you name. Call it once. Its arguments
supply initial values from the running controller. It returns the handle
whose `service` the control tick calls.

The callback receives the row's index and the accepted value. Install that
value in the corresponding controller field before returning. Firmware
acknowledges the request only after the callback returns, so the reply's
tick is the first tick that uses the value. Keep that field under the
control task's sole ownership. A raw debugger store to the field would
leave the SDK's view stale.

For a rule that exists only at run time, omit the function, the value and
the rule: `STEP: "motor.step": f32, unit = "rad";`. Pass the slot and a
`Parameter` to `swd::Control::new`. The ELF then carries no limits for the
host editor. The target still runs the parameter's checks.

### Reject writes from before a reset

Name an identity static after the mailbox and take the boot ID first. This
selects the v2 mailbox with [build matching and reset detection](firmware-identity.md).

```rust
verlet_firmware::swd_parameters! {
    static PORT, IDENTITY;
    fn start(boot_id: u64, initial: f32);
    KP: "motor.kp": f32 = initial, range = 0.0..=2.0;
}

let mut kp = 1.0;
let mut control = start(boot_id, kp);
// Run every control tick, including idle ticks.
control.service(tick, |_, value| kp = value);
```

Link with `-Tverlet.x -Tverlet-identity.x --build-id=sha1` after the board
linker script. The identity script places the GNU note in `FLASH` after
`.rodata`. Keep the note in the binary you flash. Supply a fresh nonzero
boot ID on every start, or zero to publish values read-only.

The SDK copies the build ID into a 36-byte RAM block and advances a
heartbeat on each service call. The 44-byte mailbox includes the expected
boot ID. Firmware rejects a stale boot before installing the value. The
slots and bounds have the same layout as v1.

### How a write travels

Without an identity static the image uses the v1 mailbox. It has no boot ID
and no proof of the running image. Recheck the image and values after a
reset.

The host uses [checked writes](parameter-tuning.md#edit-an-sdk-parameter).
The SWD mailbox holds one outstanding request. It uses the same validation
as an [`Exchange`](#carry-requests-over-your-own-transport) without a second
queue.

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
can still apply it when it resumes. Nothing is stored across a reset.
The revision protects the interval from submission to the tick. A value that
changed and returned to its original bits before submission looks unchanged.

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

## Name the peripherals of an STM32

The optional `stm32` feature records which part an image is for and which
signals report on each peripheral. It adds no dependency, flash or RAM.

```rust
// Once per image.
verlet_firmware::stm32::chip!("STM32H723VG");

// Next to the driver. The IDs are signals declared anywhere in the image.
verlet_firmware::stm32::peripherals! {
    USART1 {
        rx_overrun: "telemetry.rx.overruns",
        rx_framing: "telemetry.rx.framing",
        rx_noise: "telemetry.rx.noise",
    }
}
```

On a USART, UART or LPUART these three keys need a readable `u32`. Any other
snake_case key keeps its spelling and accepts every signal type. The macros
grant no operation, so a signal keeps the reads and subscriptions it had.
The image fails to link if it names two parts or declares an instance twice.

List the result with [`verlet --elf "$ELF" peripherals`](guide.md#see-what-a-build-declares).
See [STM32 diagnostics](stm32.md) for the record format and the checks.

## Find signals from the host

Inspect the catalog without a probe. The motor example declares five
capabilities with the long form. Three publish values into RAM and two are
catalog-only.

```sh
ELF=crates/verlet-firmware/tests/fixtures/motor.elf
cargo run -- --elf "$ELF" capabilities --catalog --json
cargo run -- --elf "$ELF" --chip STM32H723VG capabilities
```

`--catalog` lists every signature without bindings. Omit it to see which
operations have a binding. Without a chip, their RAM status is `unknown`.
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

In the desktop connection dialog choose **Connect**. The live
catalog starts with only the published operations and no active watches.
`motor.kp` appears read-only in the Browser. Its declaration includes
`write`, but the mirror publishes only `read`. The speed mirror also allows
`subscribe`. The polling ceiling is a host limit.

Rust callers use `ElfIndex::firmware()` for the complete catalog,
`FirmwareCapability::read_binding()` for the source and resolved physical path,
and `FirmwareCapability::probe_entry()` for the live subset. Pass entries to
`ProbeMemory::layout_entries`. The [raw symbol browser](elf.md) remains
available for inspecting storage separately, including on legacy images.

## Check an image in CI

A declaration can compile and still be unusable. A `signals!` path can name
a field the release build removed, a slot can land outside readable RAM,
and a long-form declaration can stay catalog-only. Run the check on the
release ELF.

```sh
verlet --elf "$ELF" --chip "$CHIP" capabilities --check
```

The command prints the usual listing, or the usual JSON with `--json`. It
exits 0 when the catalog contains at least one capability and every declared
operation has an `available` binding. Otherwise it exits 1 and reports the
problem on standard error. An empty catalog can mean the linker dropped
`.verlet`. Omit `--check` to list a legacy image with no SDK declarations.

```text
error: declared operations without an available binding
  motor.current read: unbound
  motor.kp write: unbound
  motor.count read: unsupported, motor::COUNTERS: no matching symbol
An unbound operation is declared in the catalog only. In SDK firmware, declare it with signals!, watch! or swd_parameters!, add it to a mirror, or remove it.
```

| Status | Cause | Fix |
| --- | --- | --- |
| `unbound` | The operation is catalog-only | Declare it with one of the three macros, add it to a mirror, or remove it |
| `unsupported` | A `signals!` path did not resolve in this ELF | Fix the path, keep full DWARF, or check that the build still stores the field |
| `blocked` | The address is outside the chip's readable RAM | Move the storage, or correct `--chip` |

With `--json` the same rows arrive as one object on standard error:
`{"code":"check_failed","message":…,"operations":[{"id":…,"operation":…,"status":…,"reason":…}]}`.
The check covers [STM32 associations](#name-the-peripherals-of-an-stm32) too.
Each problem adds a line that names its resource, such as
`USART1.rx_noise: no signal telemetry.rx.noise`. With `--json` the object
gains `"associations":[{"kind":…,"resource":…,"message":…}]`.
An ELF needs `--chip`, because an address stays `unknown` without a memory
map. `--check` excludes `--catalog`. Malformed metadata, an unsafe ID or a
dotted prefix conflict fails the command before any listing, with or
without the flag.

The check reads the ELF only. It cannot show that a board runs this build
or that a field's bytes are current.

## The long form

`capabilities!` writes each field out. `watch!` expands to it. Use it to
publish one slot from several places, or to bind fewer operations than
`read` and `subscribe`.

```rust
verlet_firmware::capabilities! {
    // Bound: firmware publishes it through RAM.
    "motor.speed": f32 {
        roles: [signal],
        unit: "rad/s",
        operations: [read, subscribe],
        mirror: static SPEED [read, subscribe],
    }
    // Readable. Its write is catalog-only.
    "motor.kp": f32 {
        roles: [parameter],
        operations: [read, write],
        mirror: static KP [read],
    }
    // Catalog-only: described in the ELF, with no storage.
    "motor.current": f32 {
        roles: [signal],
        unit: "A",
        operations: [read, subscribe],
    }
}

fn control_step(speed: f32, kp: f32) {
    SPEED.publish(speed);
    KP.publish(kp);
}
```

`operations` lists what the capability means to support. That list is
catalog metadata and binds nothing. The list after a mirror's name selects
the operations the mirror binds. A mirror never binds `write`.

Publish the gain that the control loop used, after applying it. Changing a
mirror from a debugger changes the display and leaves the controller alone.

### Catalog-only declarations

An operation without a binding is catalog-only. `motor.current` above and
the `write` of `motor.kp` are examples.

- `verlet capabilities --catalog` lists them with every other signature.
- `verlet capabilities` lists them without a `via` route. A capability with
  some bound operations marks the rest `(unbound)`.
- `read`, `watch`, `record` and `write` fail for them, and the desktop
  offers no live control. `motor.kp` appears read-only in the Browser.
- [`verlet capabilities --check`](#check-an-image-in-ci) reports each one
  and exits nonzero.

Use one to reserve an ID and unit before the firmware provides the value.
An image that keeps one on purpose cannot pass `--check` as a whole. Check
that image from the JSON listing instead, by requiring an `available`
binding for the IDs you expect. The flag has no allow list.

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

## Carry requests over your own transport

The `exchange` module is for firmware that receives requests itself, over
USB or CAN for example. The host has no binding for it. With a debug probe
as the transport, use [`swd_parameters!`](#write-over-swd).

A `Parameter` holds a scalar that the control loop reads and a request can
replace. An `Exchange` carries each request from a transport context to the
control tick and its reply back.

```rust
use verlet_firmware::{Parameter, exchange::{Exchange, Request}};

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
moves into one `exchange::Control`, so two control handles never change one parameter.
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

STM32 associations go to a separate section, `.verlet.ext`. Their
[record format](stm32.md#elf-contract) has its own version, and a bad record
cannot reject the catalog.

## Check a change

The tests read checked-in images of the motor example, so they run without an
Arm target. After changing the crate or the example, rebuild the images
and run the tests.

```sh
rustup target add thumbv7em-none-eabihf
sh crates/verlet-firmware/tests/fixtures/generate.sh
cargo test -p verlet-firmware
```

The script builds eight images covering the baseline, declarations, mirrors,
a parameter queue, SWD, identity, direct signals and STM32 associations. Linux CI checks the SDK on Cortex-M0, rebuilds the images
for Cortex-M7 and runs the round-trip tests against those fresh images.
The tests compare loadable segments and declarations. Debug symbols can
vary across builds. These offline images have no vector table or startup code.
