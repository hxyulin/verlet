# Direct signals and automatic instrumentation

The [Rust firmware SDK](firmware-sdk.md) supports two ways to give values
stable names. Link [`verlet.x`](firmware-sdk.md#link-the-declarations) and keep
the matching ELF with full DWARF. Ordinary [ELF watches](elf.md) work without
either macro.

| What you need | Use | Work on the target |
| --- | --- | --- |
| Inspect a variable while debugging | **Symbols** in the desktop or `--symbol` in the CLI | None added |
| Give existing storage a stable ID and unit | `signals!` | ELF metadata only |
| Observe an intermediate result at a particular line | `watch!` | One scalar slot and one atomic store per evaluation |
| Publish to one slot from several places | [`capabilities!`](firmware-sdk.md#the-long-form) and `Mirror::publish` | One slot and a store per publication |

Both macros declare a signal with `read` and `subscribe` exposed over probe memory.
The host polls the latest value. Neither macro enables writes, runtime discovery,
USB traffic or a target task. Parameter bounds, revisions and the SWD mailbox
stay on the [parameter path](firmware-sdk.md#write-over-swd).

## Give an existing field a name

Place the declaration in the module that defines the static. For example, a
controller keeps its last signed drive currents in a `StaticCell<Chassis>`.

```rust
static CHASSIS: StaticCell<Chassis> = StaticCell::new();

#[cfg(feature = "verlet")]
verlet_firmware::signals! {
    "drive.fl.command": f32 = CHASSIS.watch.drive_current[0], unit = "A";
    "drive.rl.command": f32 = CHASSIS.watch.drive_current[1], unit = "A";
}
```

The right side describes storage. The macro never evaluates it, borrows the
controller or changes its owner. The firmware initializes the cell and runs
the same control loop. A host requests `drive.fl.command` by ID even if the
next build moves the field.

Use a bare static identifier followed by field names and constant decimal
indices. A scalar static needs no suffix. Units are optional. Use the
SDK scalar types (`bool`, `f32`, signed and unsigned 8-, 16- and 32-bit integers).
The macro rejects calls, arithmetic, dereferences, dynamic indices and casts. Use a
mirror for conversions, conditional values and enum payloads in this version.
The interactive browser retains its explicit union and guarded variant selection.

The SDK checks syntax, [IDs](firmware-sdk.md#ids-and-scalar-types), units,
scalar names and duplicate exports.
The macro treats the path as selectors because the private fields inside
`StaticCell` are inaccessible to application code. The host checks the path
and leaf type **after linking**. A field typo can survive compilation.
Run the catalog check on the release ELF in CI.

### What zero copy guarantees

The declaration emits a non-loadable record via `verlet.x`. It emits no
pointer relocation to the root, retention attribute on the root, extra RAM
slot, or code on the control tick. The host still reads memory over the probe.

- Use fields the firmware already stores and maintains. A compiler may remove
  a store that only a debugger would observe. Even a valid address and type
  cannot prove the bytes are current. Check a changing value under release
  optimization after removing a mirror.
- Use probe-visible memory. On the H7, prefer DTCM for this state. A direct
  signal inherits the cache behavior and synchronization of its source.
- A read can catch an update in progress. A narrow read alone gives no Rust
  atomicity guarantee. Two fields can come from different ticks. Use a mirror
  for a deliberate publication point or a snapshot protocol for coherence.
- A `StaticCell` allocation flag does not prove initialization is complete.
  The declaration asserts that the application initializes the payload before
  observation. Keep the union step visible in provenance. On an identity-enabled
  board, start the heartbeat after initialization. Without identity, the user
  must establish readiness just as for a raw watch.

## Capture an expression

```rust
let error = target - measured;
#[cfg(feature = "verlet")]
verlet_firmware::watch!("drive.fl.error": f32 = error.value(), unit = "rad/s");
```

`watch!` evaluates its expression once into the declared primitive type,
publishes that value and returns it unchanged. It can also wrap an existing
calculation when the SDK is always linked.

```rust
let limited = verlet_firmware::watch!(
    "drive.fl.limited": f32 = requested.clamp(-limit, limit), unit = "A"
);
```

The macro creates one private static mirror with `capabilities!`, binds the
expression to a typed local and calls `publish`. It reuses scalar validation,
atomic stores, exported names and the v1 ELF format. It preserves float bits,
including signed zero and NaN payloads. No procedural macro,
registration step or type inference from DWARF is needed to emit the slot.

- One ID identifies one static per call site. Repeated execution, generic
  instantiations and concurrent callers share it. The last store wins.
  Repeating an ID at separate declaration sites fails the bare-metal build.
- A loop over four motors with one call site produces one value. Use four
  distinct IDs at fixed sites or declare the four stored array elements.
- A mirror starts at zero and holds its last value if the branch stops
  running. Publish a separate freshness flag or an explicit missing value
  when that distinction matters. Polling can miss short pulses.
- For optional instrumentation, gate the statement with the application's
  feature as above. Keep required side effects outside it. Disabling the
  feature removes the slot, metadata and debug-only computation. A wrapping
  expression must still run when instrumentation is disabled.

## Resolve a direct signal

Each direct signal adds a v4 row to the `.verlet` section. The root combines
`module_path!()` with the static identifier. Each selector has its own entry,
independent of whitespace and the browser's display formatting.

```json
{"v":4,"id":"drive.fl.command","type":"f32","unit":"A","roles":["signal"],"operations":["read","subscribe"],"direct":{"root":"app::CHASSIS","path":[{"field":"watch"},{"field":"drive_current"},{"index":0}],"operations":["read","subscribe"]}}
```

1. Validate the row under the existing section, line and declaration limits.
   Enforce a single source, a signal role and a nonempty subset of the declared
   read and subscribe operations. Forbid `mirror`, `swd`, limits and write.
   Retain the existing strict rules for versions 1–3. An older reader rejects
   a mixed catalog containing v4. Upgrade the host before using `signals!`.
2. Resolve exactly one qualified Rust static in this ELF. Walk only the
   requested selectors using the same layout evidence as the
   [wrapper recognizer](elf.md#compact-member-names). Check each index against
   the array bounds. Skip validated storage layers during logical matching
   while retaining every physical step. Never search by suffix, display label,
   or index into a truncated search result.
3. Permit the specific `MaybeUninit::value` step inside a recognized
   `StaticCell` payload. This checks layout only. Reject other unions,
   guards, pointers and ambiguous paths.
   Require an exact scalar type, known extent, natural alignment and a location
   inside the root. Check readable RAM against the chip before attachment.
   Reject overlap with SDK mirror, parameter, identity or mailbox storage.
4. Keep the resolved symbol ID, physical selectors, memory read and operations
   together. For example, the physical suffix for the first drive current in
   one build was `val.value.value.value.watch.drive_current[0].__0`. Recompute
   it for each ELF. Never serialize a target address in the declaration.

Malformed metadata, duplicate IDs, an ID that extends another with a dot and
conflicting SDK storage invalidate the catalog. A well-formed direct declaration with missing debug info, an optimized
out root, an unknown field or a changed leaf type stays visible with an
unavailable binding and a specific reason. Never fall back to a previous
address or silently allocate a mirror. In CI, run
[`verlet --elf "$ELF" --chip "$CHIP" capabilities --check`](firmware-sdk.md#check-an-image-in-ci).
It exits nonzero and names each operation that did not resolve.

## Use both sources together

Inspect the mixed ARM example without connecting a probe.

```sh
ELF=crates/verlet-firmware/tests/fixtures/signals.elf
cargo run --locked -- --elf "$ELF" --chip STM32H723VG capabilities --json
```

The example has a direct counter at array index 79, an automatic error
mirror and two checked parameters. The CLI and desktop use one shared
probe connection for all three kinds of storage. Only a separately validated
mailbox can add an SDK write operation.

Choose **Load N SDK signals** in the desktop. The inspector shows the source,
address and physical path. Recordings label the origin with `sdk_source`
(`direct` or `mirror`). When reopening a workspace, Verlet checks the SDK
ID and flags a changed source, unit or interpretation for review. A raw ELF
watch stays a raw watch.

Rust callers can use `FirmwareCapability::read_binding()` for both sources.
`mirror()` returns only published slots. Use `unavailable()` to inspect a
direct declaration that the host could not resolve.

## Check the cost

In the [motor example](../crates/verlet-firmware/examples/motor/src/main.rs),
compare release builds for `thumbv7em-none-eabihf` with default features off.
The `state` and `direct` builds each use 72 bytes of code and 320 bytes of
static RAM. They have identical control code. The direct declaration adds
185 bytes in the non-loadable ELF section. The standalone `watch` build uses
four bytes of static RAM for the error mirror.

Before replacing a mirror, test a changing field in the optimized firmware.
Check the code still stores that field after removing the publisher. Keep
mirrors when the signal depends on calibration, expiry or a specific point
in the control loop.
