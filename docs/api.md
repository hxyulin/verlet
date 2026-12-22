# Rust API and compatibility

Verlet is under development. Pin a Git commit in each consuming project.
Use the same revision for crates that exchange Rust values. The package
version in Cargo metadata does not identify a build. A `v1` in a wire
protocol identifies that message format only.

## Try a published revision

This example uses the first public main revision. It includes the mock and
the firmware SDK. The daemon and subsequent API work are outside this pin.

```toml
[dependencies]
verlet-core = { git = "https://github.com/hxyulin/verlet", rev = "2ddedaf7284e83b5bb703b2ab6e222b66d50ce6c", features = ["mock"] }
```

```rust
use verlet_core::{Runtime, Selector, demo};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Runtime::new();
    let id = runtime.attach_mock(demo::target()?)?;
    let session = runtime.client().open(id)?;
    let speed = session.read_selected(&"motor.state".parse()?, &[Selector::Field("speed".into())])?;
    println!("{} at {} µs", speed.value, speed.time_us);
    runtime.detach(id)?;
    Ok(())
}
```

In a separate firmware project, use the same revision.

```toml
[dependencies]
verlet-firmware = { git = "https://github.com/hxyulin/verlet", rev = "2ddedaf7284e83b5bb703b2ab6e222b66d50ce6c" }
```

The first public revision needs both root patches from its Cargo.toml for
`probe-rs-batch`. Later code in this checkout uses [direct Git
dependencies](probe-rs.md#driver-source). Check the documentation at the
revision you pin.

## Compiler and feature choices

Host crates require Rust 1.99. The firmware SDK requires Rust 1.88 and
builds without the host dependencies. The repository pins a newer toolchain
for development. Core always provides `MockTarget` for deterministic tests.
The `mock` feature adds the demo fixtures and simulated probe attachment.

## Which API owns what

| Need | Entry point | Lifetime |
| --- | --- | --- |
| Declare a signal or parameter | [`verlet-firmware`](firmware-sdk.md) | ELF declarations describe the build. A mirror or parameter belongs to the running firmware. |
| Inspect declarations and types | [`Catalog`](capabilities.md) and [`Descriptor`](types.md) | A declaration can exist without a live binding. |
| Attach a probe or mock | [`Runtime`](runtime.md) | The owner attaches once. Clients open that session by ID. |
| Consume values | [`Session`](sessions.md) and [`Watch`](subscriptions.md) | Each watch owns a cursor. Compatible readers share acquisition. |
| Replay an observation | [`Recording`](recording.md) | Replay owns the recorded catalog and never opens the target. |
| Join a session in another process | [`verlet-daemon`](daemon.md#as-built) | The daemon instance scopes the session ID. Its first client supports discovery, reads and watches. |
| Inspect a chart or edit a parameter | [`verlet-inspect`](desktop-ipc.md) | The desktop owns tabs, selection, edit IDs and the sharing switch. |

A capability ID and an operation select a signature. Validate the ordered
selector path against that signature before acquiring data. A role such as
signal or parameter helps choose a view. Only a live binding can authorize
the operation. A read of several capabilities does not imply one atomic
observation.

Keep a watch's clock and descriptor with its events. A sample has a typed
value, source timestamp and sequence. A gap preserves its reason and count.
`WatchEvent::select` uses the live watch rules on a recorded parent. If a
bounded array shrinks, that index has a gap. Other fields remain usable.
A terminal error ends the watch after queued events drain.

## Shared view contract

The desktop already shares [selected time](states.md#shared-selected-time)
across Charts, States and Model. The next two extensions should depend on
the same read-only history. Keep this API inside the desktop until a second
client needs it.

- Save a [workspace signal or formula key](workspaces.md). Resolve it to a
  tab-local `SignalId` and validate the type, unit, binding and clock on
  load. Keep unresolved keys visible. Never persist a row number or address.
- Resolve a timestamp once per tab and clock. For a pose or current state,
  take the last event at or before it, including the last of equal timestamps.
  Report the event's own time. A gap or absent history means unknown.
  Never borrow a future sample from a nearby plot cursor.
- Use the visible snapshot while frozen and the source-time index during
  replay. Recorder elapsed time orders arrivals across streams. It cannot
  align host and target clocks.
- Read bounded windows without opening a watch in a render callback. Keep
  the selected time independent of view layout. A view change must not
  acquire another reader or change the recording.

### State machines

[States](states.md) currently shows sampled bools and integer codes. Add an
optional table of exact code values and names, plus allowed directed edges.
Keep unknown codes visible as numbers. For a change from Idle at 100 µs to
Run at 140 µs, report the interval (100, 140]. A missing edge is a reason
to inspect that interval. Sampling can miss an intermediate state. A gap
breaks the chain even if the codes match on both sides.

A future firmware transition event can supply a precise timestamp, old
and new state, and optional cause. Preserve its source sequence separately
from inferred changes. Test a missed intermediate state, a gap, an unknown
code and a replay seek into the middle of a state.

### Joint models

[Model](model.md) currently poses a built-in arm. Generalize it to named
links with a parent, fixed transform, joint axis in the parent frame and
optional measured and commanded signal keys. Reject cycles and incompatible
units. Keep frame names explicit. A chassis-relative command cannot be
compared to an IMU-relative measurement without a transform.

For a gimbal with X forward, Y left and Z up, positive yaw about +Z turns
left. Positive pitch about +Y points down. Convert counts to angle, apply
the configured sign, then add the zero offset. Preserve the raw reading.
An unknown parent makes its children's world poses unknown. A stale
measurement remains distinguishable from a fresh command. Test zero and
quarter turns, reversed encoders, missing parents and replay across a gap.

Store the two configurations under separate versioned workspace extension
keys. Preserve unknown extensions on save. Neither view needs to change
the firmware protocol or introduce a plugin loader.

## Open API decisions

The [firmware identity](firmware-identity.md) and
[parameter set](parameter-sets.md) APIs separate live evidence from
portable values. The session owner checks a boot and a revision. The
desktop owns comparisons and sequential Apply and Restore. The CLI and
MCP use [short-lived plans](parameter-sets.md#cli-and-mcp) on a shared tab.

The [firmware exchange](firmware-sdk.md#carry-requests-over-your-own-transport)
already queues checked scalar parameter writes inside firmware. A host
transport still needs build and catalog negotiation, per-connection handles
for exposed operations, and bounded request and reply sizes. Reject a stale
revision before applying a write. After a lost reply, read back state and
report an unknown outcome until there is evidence. Never retry a write
automatically.

Before promising a stable API, test reconnects against changed firmware,
old recordings against new readers, and the same typed trace through direct
and daemon clients. Measure the selected runtime operations and USB buffers
against the [firmware budgets](firmware.md#fleet-h7-acceptance-targets).
