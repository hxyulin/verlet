# Verlet

Real-time debugging and instrumentation for embedded systems.

Verlet reads and watches typed signals from Rust and the CLI. The CLI uses
[probe-rs over SWD](docs/probe-rs.md). The Rust library enables this backend
with the `probe-rs` feature. Both attachment modes have been tested with fake
probes. Physical board validation is still pending.

## Inspect a hardware layout

Run these commands from the workspace root. Rustup selects the pinned toolchain.

```sh
cargo run -- probes --json
cargo run -- --chip STM32H723VG --target bench --f32 encoder.speed:0x24000000:rad/s:100 targets
cargo run -- --chip STM32H723VG --target bench --f32 encoder.speed:0x24000000:rad/s:100 capabilities --json
```

`probes` lists USB selectors without attaching. `targets` and `capabilities`
inspect the supplied layout offline. Without a layout, `targets --json`
returns `[]`. The target name defaults to `board`.

Repeat `--f32 ID:ADDRESS:UNIT[:MAX_HZ]` for each little-endian word.
Addresses accept decimal or hexadecimal with a `0x` prefix. Omit the maximum
rate to expose only reads. The example address illustrates the syntax.
Verify the chip, address, type and unit against the running image.

## Read and watch a board

Set `PROBE` to an exact selector from `probes`, `CHIP` to the exact chip
name, `ADDRESS` to the verified RAM address and `KHZ` to the requested SWD clock.

```sh
cargo run -- --probe "$PROBE" --chip "$CHIP" --speed-khz "$KHZ" --attach mem-ap \
  --f32 "encoder.speed:${ADDRESS}:rad/s:100" read encoder.speed --json
cargo run -- --probe "$PROBE" --chip "$CHIP" --speed-khz "$KHZ" --attach mem-ap \
  --f32 "encoder.speed:${ADDRESS}:rad/s:100" watch encoder.speed --rate 10 --count 5 --jsonl
```

**Choose the mode explicitly.** `mem-ap` opens the Arm memory port.
`debug` can halt cores and clear breakpoints on attach and exit. Neither
mode guarantees uninterrupted execution. Verlet never switches modes on
failure. Each invocation opens one connection and closes it on exit.

## Try the mock target

Build with the `mock` feature and select `--mock` explicitly. The demo needs
no probe, firmware or background service.

```sh
cargo run --features mock -- --mock targets
cargo run --features mock -- --mock capabilities
cargo run --features mock -- --mock capabilities --catalog
cargo run --features mock -- --mock read motor.state
cargo run --features mock -- --mock watch motor.state --select speed --rate 10 --count 5
cargo run --features mock -- --mock watch motor.state --select current --binding telemetry --count 2 --jsonl
cargo run --features mock -- --mock read sim.speed
```

The `targets` command lists available targets. Other commands open a fresh session
on `sim-1` by default. Use the IDs from the capability tree for reads and watches.

| Capability | Type | Behavior |
| --- | --- | --- |
| `motor.state` | `MotorState` | Read or watch speed, current and temperature together or select one field. |
| `motor.config` | `MotorConfig` | Inspect the active gains and their limits. The demo exposes only reads. |
| `sim.speed` | `f32` | Rises from 8 to 12 rad/s in one second and falls back in the next. |
| `sim.counter` | `u64` | Starts at 9007199254740993 and increments once per millisecond of target time. |

`capabilities` shows the operations advertised at runtime. Use `--catalog` to
inspect all declarations without opening a session. The demo catalog also
describes a configuration write and a `motor.home` procedure. Neither has a
runtime binding. The CLI only issues reads and subscriptions.

Pass `--select` separately from the ID. For example, `read motor.config --select kp`
reads one gain. Nested records and arrays use paths such as `'motors[1].current'`.

Each demo command starts a fresh in-process runtime with one mock target at
time zero. The worker schedules both polls and demo telemetry. At a given
target time, all watches see the same counter value regardless of their rate.

The CLI samples immediately. The default rate is 10 Hz. Use `--rate`
to request 1 to 1000 Hz. Omit `--count` to watch until interrupted.

### Choose a watch binding

`motor.state` has two subscription bindings. The session picks the first
available one that meets your rate and clock requirements.

| Binding | Acquisition | Clock | Maximum rate |
| --- | --- | --- | --- |
| `mock` | Poll the current record | Host | 100 Hz |
| `telemetry` | Receive a complete record | Target | 1000 Hz |

At 500 Hz the session picks `telemetry`. At 10 Hz you can request it with
`--binding telemetry` or require target timestamps with `--clock target`.
A pinned request fails if that binding cannot meet the requirements.
A running watch never changes bindings. The demo simulates both clocks
from zero so you can compare the same waveform through either route.

## Use the CLI from a script

```sh
cargo run --quiet --features mock -- --mock targets --json
cargo run --quiet --features mock -- --mock --target sim-1 capabilities --json
cargo run --quiet --features mock -- --mock capabilities --catalog --json
cargo run --quiet --features mock -- --mock watch motor.state --select current --count 2 --jsonl
cargo run --quiet --features mock -- --mock read sim.counter --json
cargo run --quiet --features mock -- --mock watch sim.counter --count 3 --jsonl
```

Discovery and capability queries return JSON arrays. Each capability lists its
`roles`, `operations`, local `types` table and `bindings`. Find the operation you
want and resolve its input or output against that table. Each binding reports
its ID, provider (`source`), operation, status and any reason it cannot run.
Subscribe bindings also report `acquisition`, `clock` and `max_rate_hz`.

A read returns one object with the chosen binding, a `time_us` timestamp and a
value. Resolve its type with `read.types[read.type]`, even for a scalar. A watch
writes a schema, a stream description and a clock description, then one
`sample` or `gap` record per line. The stream identifies the chosen `binding` and `acquisition`.
The clock record gives the timestamp source and unit. Resolve the stream type with
`schema.types[stream.type]`. See the [structured output examples](docs/types.md#host-output).

Timestamps, sequence numbers, gap counts and `u64` values use decimal strings.
The `--count` limit includes gaps and excludes the three header records.
Each gap has a stable [code](docs/failures.md#reads-and-watches) and a
human-readable `reason`. A missing element in a bounded array produces a gap
only for clients that selected it. The watch continues at the next deadline.

The runtime keeps acquiring while the CLI writes output. If a pipe blocks
long enough to exhaust the 64-entry history, the next gap reports
`buffer_overrun` and the number of lost samples.

A terminal error leaves previous records on stdout. In structured modes the CLI
writes one object with `code` and `message` to stderr.

| Exit status | Error codes |
| --- | --- |
| 1 | `unknown_target`, `ambiguous_target`, `unknown_capability`, `invalid_selection`, `element_absent`, `invalid_result`, `unsupported_operation`, `unknown_binding`, `clock_mismatch`, `binding_unavailable`, `invalid_rate`, `sample_gap`, `source_failed`, `disconnected`, `invalid_metadata`, `duplicate_capability`, `time_overflow`, `io_error` |
| 1 (probe) | `probe_busy`, `queue_full` |
| 1 (runtime) | `runtime_stopped`, `unknown_session`, `session_closing`, `worker_start_failed`, `worker_panicked`, `session_id_exhausted` |
| 2 | `invalid_arguments` |

## Mock a target in Rust

The CLI builds its demo in [demo.rs](crates/verlet-cli/src/demo.rs).
The [Rust API example](crates/verlet-core/src/lib.rs) shows how to create a
`MockTarget`, add a typed `MockSignal` and open a session.

Drive polls and [scheduled mock streams](docs/subscriptions.md#scheduled-mock-streams)
with `target.sample_due()` after opening the watches
and after advancing to each deadline. `target.advance_us(delta)` only moves
the clock. For [incoming streams](docs/subscriptions.md#incoming-streams),
use `target.stream(&watch)?` to supply timestamped records. `watch.poll()` consumes
one buffered event at a time. One-shot reads still work without a sampling pass.

Two sessions on the same mock target can [share a subscription](docs/subscriptions.md)
while reading at different times. Keep the target alive while driving it.
Dropping a session leaves its watches running. Dropping the target disconnects
all sessions. Use `set_value` to override the shared sample and `disconnect` to
simulate loss of the target.

Use `MockSignal::try_f32` or `MockSignal::try_u64` to inject a missing observation,
a failed source or a disconnection. See [session behavior](docs/architecture.md#current-implementation)
for how each affects reads and watches.

Write and invoke handlers return `CallError`. Use `Rejected` only when the
target declined the request without applying it. A lost reply leaves the
outcome unknown. The session never retries these operations automatically.

## Share a managed session

Hand a configured mock to the [host runtime](docs/runtime.md) to run polls
and scheduled streams independently of client output. Each client opens the same attachment ID.
A blocked recorder can fall behind without delaying the plot.

```rust
let runtime = Runtime::new();
let id = runtime.attach_mock(board)?;
let mut recorder = runtime.client().open(id)?.watch(&speed, 100)?;
let mut plot = runtime.client().open(id)?.watch(&speed, 100)?;

let received = recorder.recv_timeout(Duration::from_millis(250))?;
let ready = plot.poll()?;
runtime.shutdown()?;
```

The [complete Rust example](crates/verlet-core/src/runtime.rs) runs without
hardware. Separate CLI invocations have separate runtimes. Sharing a live
connection across processes will require a longer-lived host.

## Development

Run `prek install` in each worktree to install the pre-commit and commit-message
hooks. Use Conventional Commit subjects such as `feat(core): share subscriptions`
or `fix(cli): preserve the last sample`.

Text files use UTF-8 without a byte order mark and LF line endings. If a hook
fixes a file, review and stage the changes before retrying. Rust changes must
pass rustfmt and Clippy. Run the checks and tests locally with

```sh
prek run --all-files
cargo test --workspace --all-features --locked
```

## Design

- [Architecture and platform priorities](docs/architecture.md)
- [Host session runtime](docs/runtime.md)
- [Session ownership and the internal provider boundary](docs/sessions.md)
- [Live memory watches with probe-rs](docs/probe-rs.md)
- [Shared subscriptions and the mock sampling loop](docs/subscriptions.md)
- [Devices, bindings and capability discovery](docs/capabilities.md)
- [Operation failures and sample gaps](docs/failures.md)
- [Proposed firmware declarations in Rust and C](docs/firmware.md)
- [Firmware resource limits and Fleet H7 targets](docs/firmware.md#firmware-resource-limits)
- [Types, values and recordings](docs/types.md)

## License

Choose either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE).
