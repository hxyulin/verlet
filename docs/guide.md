# Verlet guide

[Install Verlet](install.md) or [replay an example](https://hxyulin.github.io/verlet/app/#example) in your browser.
This guide follows the development build. Run Cargo commands from the repository root. Rustup selects the pinned toolchain.

- [Plot the demo](#plot-the-demo-on-desktop) or [record and replay](#record-and-replay)
- [Browse STM32 peripherals offline](#browse-peripherals-offline)
- [Inspect a layout](#inspect-a-hardware-layout), [search firmware](#discover-signals-in-firmware) or [read a board](#read-and-watch-a-board)
- [Read a raw serial console](#read-a-raw-serial-console) or [read RTT over SWD](#read-an-rtt-console)
- [Connect over serial](#connect-over-serial) or [share a board with the desktop](desktop.md#share-a-probe-with-the-cli)
- [Try the mock CLI](#try-the-mock-target), [describe your own mock](mock-profiles.md) or [use structured output](#use-the-cli-from-a-script)
- [Choose a Rust API and pin a revision](api.md)
- [Mock a target in Rust](#mock-a-target-in-rust) or [share a session](#share-a-managed-session)
- [Design and reference](#design-and-reference)

## Plot the demo on desktop

```sh
cargo run -p verlet-desktop --features mock
```

Choose **Start guide** on the welcome screen to
[plot a motor's requested and measured speeds together](desktop-startup.md#guided-motor-demo).
You can also choose **Skip to Home** and follow the steps below.

On the [desktop](desktop.md) Home screen, choose **Try demo** to open a
mock session with live speed and current charts. Drag **current** from
**Watches** onto the speed chart. The preview shows the right axis. You
can also choose **+ Trace** on the speed chart and select current.
**Freeze** holds the charts while **Latest**
keeps updating. Choose **Live** to follow incoming samples again.

To [capture a crossing](charts.md#capture-on-a-trigger), click the speed
trace name, choose **Trigger…**, set the rising level to `10` and choose
**Arm**. Choose **Live** to resume or **Rearm** to capture another crossing.

Choose **+ → PI tuning demo** to [compare PI gains](parameter-tuning.md#compare-with-a-pinned-trial).
Pin a complete trial, apply a different gain and compare settling time and
overshoot once the next complete trial appears.

Shift-drag across a plot to [measure an interval](desktop.md#measure-a-time-interval).
Choose **More** to compare traces and pin statistics below the charts.
Choose **Done**, then click the speed trace and choose **Transform → Mean ·
100 ms → Add trace** to [overlay a moving mean](desktop.md#transform-a-trace).
Choose **+ Chart → Formula**, name the result `ripple` and enter
`speed - smooth` to plot the residual. [Save both formulas](workspaces.md#version-2)
with the layout or try the [analysis workspace](examples/analysis.verlet.toml).

The [tracking workspace](examples/tracking.verlet.toml) compares two
watches at different rates. Edit `error` to compare **Exact** with
**Previous** and inspect the age of the reference at a cursor.

```sh
cargo run -p verlet-desktop --features mock -- docs/examples/tracking.verlet.toml
```

To [find oscillations](desktop.md#analyze-a-trace), choose **10 s**,
let the plot fill, then click the speed trace name and choose **Frequency & spectrum**.
The demo triangle repeats at 0.5 Hz. Open **Spectrum** to inspect its harmonics.

To [inspect a mode change](states.md), watch `drive.status.mode`, then
choose **States** and step between the changes with the arrows.

Choose **Workspace → Save as** to reuse a layout on a live session or an
MCAP recording. Try the [motor workspace](examples/motor.verlet.toml).

```sh
cargo run -p verlet-desktop --features mock -- docs/examples/motor.verlet.toml
```

To use a board, run `cargo run -p verlet-desktop` and choose
[Connect](desktop.md#connect-a-board). The desktop records both SWD and mock
sessions and opens completed Verlet recordings.

## Record and replay

```sh
cargo run --features mock -- --mock record motor.state sim.counter --rate 100 --count 500 -o run.mcap
cargo run -- replay run.mcap --from-ms 500 --speed 2
cargo run -- replay run.mcap --instant --jsonl
cargo run -- replay run.mcap --summary --json
cargo run -p verlet-desktop -- run.mcap
```

Choose a new filename for each run. Omit `--count` and press Ctrl-C to
finish an interactive capture. Replay works offline without an ELF or a
mock target. If you apply parameters while recording, CLI replay shows the
[recorded writes](recording.md#recorded-writes) and their outcomes without
sending any commands to the target. The [recording guide](recording.md) covers the Rust API,
clock domains, file limits and failure handling.

## Browse peripherals offline

Use a build from this checkout. The first bundled part is the STM32H723VG.
With `--chip` or `--elf` the command reads local files and opens no probe,
port or daemon session. It needs one of the two.

```sh
verlet --chip STM32H723VG peripherals
verlet --chip STM32H723VG peripherals USART1
verlet --chip STM32H723VG peripherals USART1 --register CR1 --json
verlet --chip STM32H723VG peripherals --search PA10
```

Choosing an instance lists pin options, DMA requests, interrupts and
registers. For example, USART1 can receive on PA10 with alternate function
7. Check the board schematic and driver setup to find the actual route.
`--register` describes the bits in a register without reading its value.
Use the [driver counters](#connect-over-serial) for live diagnostics.

Search across the chip or supply an instance to narrow the results. Each
page holds up to 64 matches. With `--json`, pass `next_offset` to
`--skip` to continue. See [STM32 diagnostics](stm32.md) for the data source.

### See what a build declares

Firmware can [name its part and the signals each driver reports](firmware-sdk.md#name-the-peripherals-of-an-stm32).
Pass its ELF to list those instances first. `--chip` is optional when the
image names its part.

```sh
verlet --elf "$ELF" peripherals
verlet --elf "$ELF" peripherals USART1 --json
```

```text
Declared
  USART1
    Driver overrun reports  telemetry.rx.overruns
    Framing errors          telemetry.rx.framing
    Noise errors            telemetry.rx.noise
```

Read or watch a metric by the ID beside it. Pins, DMA requests and interrupts
come from the chip description. They are options, not what this build
configured. With `--json` a declared instance carries `declared`,
`validation` and `metrics`. `validation` is `unchecked` when no description
covers the part. `firmware.problems` lists declarations that failed a check.

`verlet peripherals --session "$session"` lists the same for a session that
was attached with the ELF's SDK declarations. It asks the daemon only and
reads nothing from the target.

## Inspect a hardware layout

```sh
cargo run -- probes --json
cargo run -- --chip STM32H723VG --target bench --f32 encoder.speed:0x24000000:rad/s:100 targets
cargo run -- --chip STM32H723VG --target bench --f32 encoder.speed:0x24000000:rad/s:100 capabilities --json
```

`probes` lists USB selectors without attaching. `targets` and `capabilities`
inspect the supplied layout offline. Without a layout, `targets --json`
returns `[]`. The target name defaults to `board`.

Repeat `--memory ID:TYPE:ADDRESS[:UNIT[:MAX_HZ]]` to declare signals.
Use `u8`, `u16`, `u32`, `i8`, `i16`, `i32`, `f32` or `bool`. An empty unit
allows a rate without a unit. The older `--f32 ID:ADDRESS:UNIT[:MAX_HZ]`
syntax still works.

```sh
cargo run -- --chip STM32H723VG --memory ticks:u32:0x20010000::50 \
  --memory ready:bool:0x20010004 capabilities --json
```

Addresses accept decimal or hexadecimal with a `0x` prefix. Omit the maximum
rate to expose only reads. The example address illustrates the syntax.
Verify the chip, address, type and unit against the running image.

## Discover signals in firmware

For [SDK declarations](firmware-sdk.md#find-signals-from-the-host), run
`cargo run -- --elf "$ELF" capabilities --json`. Supply `--chip` to check the
RAM map. [Direct fields and expression mirrors](signal-declarations.md) share
the same `read`, `watch` and `record` commands. A direct field that the linker
removed appears as unsupported. Inspect the binding reason in the JSON output,
or add `--check` to [fail a CI job](firmware-sdk.md#check-an-image-in-ci) on
any declared operation without an available binding.
Use [write](parameter-tuning.md#edit-an-sdk-parameter) for an SDK parameter
with a firmware handler. For explicit debugger writes, see [Edit a scalar in RAM](parameter-tuning.md#edit-a-scalar-in-ram).

These examples inspect the [ARM fixture](../crates/verlet-core/tests/fixtures/elf)
without opening a probe. Its Rust `GIMBAL` static contains two motors.

```sh
ELF=crates/verlet-core/tests/fixtures/elf/app.elf
cargo run -- --elf "$ELF" symbols GIMBAL
cargo run -- --elf "$ELF" symbols --members angle
cargo run -- --elf "$ELF" symbols --members MOUNT.yaw.angle --json
cargo run -- --elf "$ELF" symbols --symbol 'drive::Loop<float, 4>::state' --json
cargo run -- --elf "$ELF" --chip STM32H723VG symbols \
  --symbol app::control::GIMBAL --member 'motors[1].current'
```

Use `symbols --members` to [search inside statics](elf.md#compact-member-names).
For example, `MOUNT.yaw.angle` expands to the root `app::wrappers::MOUNT`
and the physical member `val.value.yaw.angle.__0`.

Use `--symbol` for a qualified name, `--linkage` for a linker name or
`--symbol-id` for one definition in that file. Use `--member` to follow
fields and fixed array indices. A chip name adds a readable RAM check.
To inspect a union, name the member explicitly, for example
`--symbol choice --member gain`. Verlet shows that interpretation even
when the active member or initialization state is unknown.
See [ELF and DWARF discovery](elf.md) for the Rust API and limits.

## Flash and inspect a board

These commands require alpha.2 or a build from this checkout.
You can review a flash plan without a probe or an attached board.

```sh
verlet board flash --chip STM32H723VG --elf firmware.elf --dry-run
```

Check the sectors, boot address and warnings against your board's flash
layout. [Board control](board-control.md) covers verify, flash, reset and run.
[Debug inspection](debug-inspection.md) covers memory, peripheral registers,
fault status and call stacks. Use a free SWD probe or pass the ID of a
running service session. On desktop, open [Board tools](desktop.md#board-tools)
from the connected tab.

```sh
verlet inspect fault --session "$session"
verlet inspect backtrace --session "$session" --elf firmware.elf --halt
```

The second command can stop the core briefly. During a signal recording,
the service saves both reports. Read them later with
`verlet replay trial.mcap --diagnostics --instant`.

## Read and watch a board

**MEM-AP is the default.** It opens the Arm memory port. Opting into
`--attach debug` can halt cores and clear breakpoints on attach and exit. Neither
mode guarantees uninterrupted execution. Verlet never switches modes on
failure. Each invocation opens one connection and closes it on exit.

Set `PROBE` to an exact selector from `probes`, `CHIP` to the exact chip
name and `ADDRESS` to the verified RAM address. The default clock starts at
4,000 kHz. Use `--speed-khz 10000` for a faster probe or `--speed-khz 1000`
for a slower link. Explicit requests disable [clock fallback](probe-rs.md#swd-clock-and-polling-rate).

```sh
cargo run -- --probe "$PROBE" --chip "$CHIP" \
  --f32 "encoder.speed:${ADDRESS}:rad/s:100" read encoder.speed --json
cargo run -- --probe "$PROBE" --chip "$CHIP" \
  --f32 "encoder.speed:${ADDRESS}:rad/s:100" watch encoder.speed --rate 10 --count 5 --jsonl
```

With an ELF from the running build, replace the manual declaration with
an exact selection. This example assumes your firmware has the same
`GIMBAL` layout as the example above. Set `FIRMWARE` to your own image.

```sh
cargo run -- --elf "$FIRMWARE" --probe "$PROBE" --chip "$CHIP" \
  watch motor.current --symbol app::control::GIMBAL \
  --member 'motors[1].current' --unit A --rate 10 --count 5 --jsonl
```

Use `read ticks ready --json` with the two manual declarations above and
your attachment options to read both values through one connection.
Reads run in order. Each has its own timestamp. For independent values,
use `read ticks ready --batch --json`. The [worker](runtime.md#probe-io)
can group the reads and return both with the same completion time.
Output stays in argument order. Omit `--batch` when reading the same
address twice to see whether it changed. A watch streams one ID.

Memory reads require natural alignment and readable RAM. For an explicit
interpretation, use `--as TYPE`. Add `--offset BYTES` before any pointer
steps. Each `--deref BYTES` loads a 32-bit pointer and adds a signed byte
offset. The CLI applies these options to the first ID. For example, inspect
a [published float](../crates/verlet-core/tests/fixtures/elf/mirror.rs) or
plan a pointer read offline.

```sh
cargo run -- --elf "$ELF" --chip STM32H723VG symbols --linkage verlet.yaw.error --as f32
cargo run -- --elf "$ELF" symbols --symbol app::control::GIMBAL --member ptr --deref 0 --as f32
```

The second command resolves the pointer slot. A live read follows the
pointer every time. See [memory reads](probe-rs.md#memory-reads)
for the transfer rules and failure behavior.

ELF-derived reads and stream headers include an `origin` with the host
artifact, definition, member path, address and match state. A live
[SDK identity](firmware-identity.md) produces `verified`. Legacy images
remain `unverified` and require a manual check.
Omit `--unit` when the unit is unknown.

## Inspect CAN and CAN FD

For direct USB capture, use [Damiao USB2FDCAN](can.md#damiao-usb2fdcan).
Run `verlet can adapters` to check the adapter's selector and bitrates.
Use `verlet can replay bus.mcap` for raw bus recordings.

Attach an ELF with [receive observers](can-observer.md). List them before
choosing a source. The example reads through the debug probe. It sends
nothing on the bus.

```sh
sid=$(verlet --chip STM32H723VG --probe "$probe" --elf app.elf attach)
verlet can --session "$sid"
verlet can --session "$sid" chassis.can --stats
verlet can --session "$sid" chassis.can --follow --output chassis.mcap
# After Ctrl-C
verlet replay chassis.mcap --instant
```

The [desktop](desktop.md#inspect-can-traffic) and
[session MCP adapter](can.md#frames-recorded-by-firmware) can read the
same history concurrently. The recording ends when its client stops.

## Read an RTT console

Use the [desktop Console tab](desktop.md#read-an-rtt-console) or build the CLI
from this checkout. Firmware must initialize a SEGGER RTT
control block in probe-visible RAM. For Rust firmware, calling
`rtt_target::rtt_init_defmt!(rtt_target::ChannelMode::NoBlockSkip, 1024);`
at startup creates a nonblocking defmt channel. Linking the logger alone
does not initialize the channel.

For one console, use the exact running ELF. This command starts a private
daemon attachment and releases it on exit. Stop with Ctrl-C or set
`--duration-ms` for a bounded capture.

```sh
verlet rtt --chip "$CHIP" --probe "$PROBE" --elf "$FIRMWARE" --format defmt
```

For a console alongside watches, attach once. Use the session ID from
the first command in each terminal. An ELF with SDK signals makes them
available to the same session. A plain RTT image can start with no signals.

```sh
id=$(verlet --chip "$CHIP" --probe "$PROBE" --elf "$FIRMWARE" attach --rtt)
echo "$id"
verlet capabilities --session "$id" --map
verlet rtt --session "$id" --elf "$FIRMWARE" --format defmt --jsonl
# In another terminal, use the printed ID and a signal from your image.
verlet capabilities --session "$id"
verlet watch board.uptime --session "$id" --rate 10
```

The default is UTF-8 text on up channel 0. For example, read text on
channel 1 or save five seconds of exact channel 0 bytes.

```sh
verlet rtt --session "$id" --channel 1
verlet rtt --session "$id" --format raw --duration-ms 5000 > channel0.bin
verlet detach "$id"
```

- `--jsonl` emits text chunks or raw byte arrays with a channel and byte
  offset. Defmt emits a record per frame with level, timestamp and message.
  The CLI reports malformed rzCOBS frames and resumes at the next frame.
  Unframed defmt cannot resynchronize after corruption.
- The CLI resolves `_SEGGER_RTT` from the ELF. If absent, supply a known
  `--rtt-address 0x…` on the direct command or on `attach --rtt`. Verlet
  never scans RAM. Defmt still needs the ELF for its format table.
- **Reading advances the up channel's read offset in RAM.** An ordinary
  attachment cannot drain RTT. Verlet leaves channel modes and down channels
  alone. Avoid blocking firmware log modes, since the daemon only drains
  while a client polls. The target can discard logs before the host sees them.
- Each console starts at the oldest byte in the daemon's 64 KiB history
  for that channel. A reader that falls behind this window stops with a
  lost-byte count. An external reader, changed descriptor or reset can
  invalidate the cursor. Detach and reconnect after a firmware restart.

## Read a raw serial console

Use a UART adapter or a USB CDC device that appears as a serial port.
Build the CLI and daemon from this checkout. The console defaults to
115200 baud, 8 data bits, no parity, one stop bit and no flow control.
Verlet sends no handshake or data. Opening a port can still change control
lines such as DTR or RTS and reset some boards.

Read text until Ctrl+C, save five seconds of binary data, or decode
`defmt` with the matching firmware ELF.

```sh
verlet console --serial /dev/ttyUSB0
verlet console --serial /dev/ttyUSB0 --baud 921600 --format raw --duration-ms 5000 > boot.bin
verlet console --serial /dev/ttyUSB0 --format defmt --elf firmware.elf
```

Each command opens a private session. To keep receiving between commands
and [join from the desktop](desktop.md#read-a-raw-serial-console), attach
once and share the session ID.

```sh
session=$(verlet attach --serial /dev/ttyUSB0 --console)
verlet capabilities --session "$session" --map
verlet console --session "$session" --format raw --jsonl --duration-ms 1000
verlet detach "$session"
```

- The daemon starts receiving at attach and retains the last 64 KiB.
  Readers start at the oldest retained byte and advance independently in
  chunks of up to 4096 bytes. If a reader falls behind, it stops and
  reports the bytes lost from host history. There is no device loss counter.
- `--jsonl` emits text fragments, raw byte arrays or decoded frames.
  There is one stream per port, so rows omit the RTT channel number.
  The port supplies no firmware identity. Check the ELF before decoding.
- Choose the mode before opening the port. The daemon gives one session
  exclusive access. Plain `attach --serial` starts the binary runtime
  handshake. Use `--console` for logs and detach before changing modes.

## Connect over serial

Use a dedicated port running the [Verlet firmware protocol](firmware-runtime.md#implementation-status).
A console, a defmt stream or an existing SWD-only build cannot answer the
catalog request. Opening the port sends binary requests. No ELF is needed.

Build matching versions of the CLI and desktop from this checkout.
Replace the port with your device path, such as `/dev/cu.usbserial-A1`
on macOS, `/dev/ttyUSB0` on Linux or `COM3` on Windows. Both ends must
use the same baud rate, 8 data bits, no parity, one stop bit and no flow
control. The default is 921600. Use `--baud 115200` for a slower board.

For a quick check, run a single command.

```sh
verlet --serial /dev/ttyUSB0 capabilities --json
```

For repeated commands, attach once. Replace `loop.ticks` with an ID from
the catalog. The example assumes a 1 ms control tick and a signal exposed
for both reading and subscribing.

```sh
session=$(verlet attach --serial /dev/ttyUSB0 --baud 921600 --target bench)
verlet capabilities --session "$session" --check
verlet diagnostics --session "$session" --json
verlet read loop.ticks --session "$session" --json
verlet watch loop.ticks --session "$session" --rate 100 --count 5 --jsonl
verlet record loop.ticks --session "$session" --rate 100 --count 500 -o bench.mcap
verlet recordings --session "$session"
```

Use `verlet-desktop --session "$session"`, `verlet serve --session "$session"`
or `verlet mcp --session "$session"` to use the same session from another
client. The daemon owns the port. When the recording is complete and all
clients are done, run `verlet detach "$session"`.

The [H723 example](../crates/verlet-embassy/examples/h723-usart/README.md)
also counts receive errors reported by the USART driver since boot.
While the session is open, inspect all three totals with one command.

```sh
verlet read telemetry.rx.overruns telemetry.rx.framing telemetry.rx.noise --session "$session" --json
```

An overrun can come from the USART or the DMA ring. One failed read
can also count as a link fault, so avoid adding the two counts together.

### Serial runtime session behavior

- `diagnostics --session` and MCP `session_status` show the same cached
  `link` data. The host counts bad frames and stale messages. The board
  reports receive errors and drops per active stream on each heartbeat.
  Until the first reply, `device_time_us` is null.
- A direct `--serial` read, watch, catalog query or recording opens a
  private session for that command. A direct recording waits for the MCAP
  footer. With `--session`, recording starts a background job.
- The firmware controls which values are visible. Watches use the target
  clock. Choose a rate that divides the control tick frequency exactly.
  The device can reject a subscription if it exceeds the serial budget.
- Serial is read-only. Memory addresses, ELF, probe options, `--mock` and
  `--session` cannot be combined with `--serial`. After a disconnect or
  a one-shot command, the board can keep its lease for three seconds.
  A new attachment retries for up to 3.5 seconds.

### Capture an Embassy task trace

Build the [H723 example](../crates/verlet-embassy/examples/h723-usart/README.md#task-profile)
with `--features profile`. Use a matching build of Verlet. On a dedicated
serial link, capture five seconds and inspect the first 20 scheduler events.

```sh
verlet --serial /dev/ttyUSB0 trace -o tasks.mcap --duration-ms 5000
verlet replay tasks.mcap --instant --count 20
verlet-desktop tasks.mcap
```

For an attached board, use `verlet trace --session "$session" -o tasks.mcap`.
Press Ctrl-C to finish the file. The command runs in the foreground and
writes the file on the CLI host. One reader at a time can drain a task
trace. Stop the desktop task reader before starting CLI capture on the
same session. Signal watches can continue.

Check the reported lost count before interpreting queue latency or missed
deadlines. The board can produce events faster than the link carries them.
The [task timeline](task-timeline.md) excludes interrupted spans from its
timing statistics.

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

In a terminal, `watch` shows time in seconds and gives each field of a small
record its own column. Use `NO_COLOR=1` to turn off highlighting. Redirected
output is plain text. For scripts use `read --json` or `watch --jsonl` to keep
the typed schema and timestamps in microseconds.

To mock your own signals without Rust, write a [mock profile](mock-profiles.md).

The `targets` command lists available targets. Other commands open a fresh session
on `sim-1` by default. Use the IDs from the capability tree for reads and watches.

| Capability | Type | Behavior |
| --- | --- | --- |
| `motor.state` | `MotorState` | Read or watch speed, current and temperature together or select one field. |
| `motor.config` | `MotorConfig` | Read or watch the active gains. Only the tuning demo accepts writes. |
| `sim.speed` | `f32` | Rises from 8 to 12 rad/s in one second and falls back in the next. |
| `sim.counter` | `u64` | Starts at 9007199254740993 and increments once per millisecond of target time. |

`capabilities` shows the operations advertised at runtime. Use `--catalog` to
inspect all declarations without opening a session. The demo catalog also
describes a configuration write and a `motor.home` procedure. Neither has a
runtime binding. The CLI only issues reads and subscriptions.

If there are more than 40 entries, plain text shows a count for each path. Pass
a path to `--search` to list its entries, or use `--all` to list everything.
`--json` always lists everything.

Pass `--select` separately from the ID. For example, `read motor.config --select kp`
reads one gain. Use `watch motor.config --select kp --count 5` to sample it five times.
Nested records and arrays use paths such as `'motors[1].current'`.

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

By default, discovery and capability queries return JSON arrays. Each capability lists its
`roles`, `operations`, local `types` table and `bindings`. Find the operation you
want and resolve its input or output against that table. Each binding reports
its ID, provider (`source`), operation, status and any reason it cannot run.
Subscribe bindings also report `acquisition`, `clock` and `max_rate_hz`.
Use [`--map`](#inspect-a-session-map) to include session actions in a JSON object.

Search IDs and display paths by case-insensitive substring.
Catalog rows use `id`. Read results use `capability`.
A multi-read checks all IDs before the first read.
An unknown ID sends the list of missing IDs and any close matches to stderr.
Check the exit code before parsing stdout.

```sh
# Look up a missing signal before retrying.
verlet --mock capabilities --search countr --json   # []
verlet --mock capabilities --search count --json    # includes sim.counter
verlet --mock read sim.counter --json               # one object
verlet --mock read sim.counter --json --array       # one row
verlet --mock read sim.counter sim.speed --json --array  # two rows
```

Use `--json --array` to iterate over results regardless of how many IDs you pass.
By default a single read returns one object with the chosen binding, a `time_us`
timestamp and a value. Multiple IDs return an ordered array of these
objects. If any read fails, the CLI emits no partial output. Resolve its type with `read.types[read.type]`, even for a scalar. A watch
writes a schema, a stream description and a clock description, then one
`sample` or `gap` record per line. The stream identifies the chosen `binding` and `acquisition`.
The clock record gives the timestamp source and unit. Resolve the stream type with
`schema.types[stream.type]`. See the [structured output examples](types.md#host-output).

Timestamps, sequence numbers, gap counts and `u64` values use decimal strings.
The `--count` limit includes gaps and excludes the three header records.
Each gap has a stable [code](failures.md#reads-and-watches) and a
human-readable `reason`. A missing element in a bounded array produces a gap
only for clients that selected it. The watch continues at the next deadline.

For several signals, `sample` opens an ordinary subscription for each ID.
Choose one bound. `--count` counts sample and gap events per stream.
`--duration-ms` limits host time after subscriptions open.

```sh
verlet --mock sample sim.counter sim.speed --rate 50 --count 10
verlet sample motor.state motor.config --session "$session" --rate 10 --duration-ms 500
```

The first line of each stream gives its number, `capability`, source `clock` and unit.
Each later line is a sample or gap with that stream number, `time_us` and a sequence
number. A gap includes `count`, `code` and `reason`.
Values from different signals are not a simultaneous snapshot.
Compare timestamps only within the same clock domain.

The runtime keeps acquiring while the CLI writes output. If a pipe blocks
long enough to exhaust the 64-entry history, the next gap reports
`buffer_overrun` and the number of lost samples.

A terminal error leaves previous records on stdout. In structured modes the CLI
writes one object with `code` and `message` to stderr.

| Exit status | Error codes |
| --- | --- |
| 1 | `unknown_target`, `ambiguous_target`, `unknown_capability`, `invalid_selection`, `element_absent`, `invalid_result`, `unsupported_operation`, `unknown_binding`, `clock_mismatch`, `binding_unavailable`, `invalid_rate`, `sample_gap`, `source_failed`, `disconnected`, `invalid_metadata`, `duplicate_capability`, `time_overflow`, `io_error`, `recording_error`, `recording_limit` |
| 1 (ELF) | `invalid_elf`, `elf_limit`, `unknown_symbol`, `ambiguous_symbol`, `stale_symbol`, `artifact_mismatch`, `missing_debug_info`, `dynamic_location`, `conflicting_evidence`, `unsupported_type`, `unsupported_image`, `outside_storage`, `outside_ram`, `unaligned`, `member_required`, `invalid_member`, `guarded_payload`, `address_overflow` |
| 1 (firmware build) | `build_failed`, `image_mismatch` |
| 1 (probe) | `probe_busy`, `queue_full` |
| 1 (runtime) | `runtime_stopped`, `unknown_session`, `session_closing`, `worker_start_failed`, `worker_panicked`, `session_id_exhausted` |
| 2 | `invalid_arguments` |

## Mock a target in Rust

The CLI and desktop share the `mock` feature's fixture in [demo.rs](../crates/verlet-core/src/demo.rs).
The [Rust API example](../crates/verlet-core/src/lib.rs) shows how to create a
`MockTarget`, add a typed `MockSignal` and open a session.

Drive polls and [scheduled mock streams](subscriptions.md#scheduled-mock-streams)
with `target.sample_due()` after opening the watches
and after advancing to each deadline. `target.advance_us(delta)` only moves
the clock. For [incoming streams](subscriptions.md#incoming-streams),
use `target.stream(&watch)?` to supply timestamped records. `watch.poll()` consumes
one buffered event at a time. One-shot reads still work without a sampling pass.

Two sessions on the same mock target can [share a subscription](subscriptions.md)
while reading at different times. Keep the target alive while driving it.
Dropping a session leaves its watches running. Dropping the target disconnects
all sessions. Use `set_value` to override the shared sample and `disconnect` to
simulate loss of the target.

Use `MockSignal::try_f32` or `MockSignal::try_u64` to inject a missing observation,
a failed source or a disconnection. See [session behavior](architecture.md#current-implementation)
for how each affects reads and watches.

Write and invoke handlers return `CallError`. Use `Rejected` only when the
target declined the request without applying it. A lost reply leaves the
outcome unknown. The session never retries these operations automatically.

## Share a managed session

Hand a configured mock to the [host runtime](runtime.md) to run polls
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

The [complete Rust example](../crates/verlet-core/src/runtime.rs) runs without
hardware. Separate CLI invocations have separate runtimes unless they name
a session of the shared service.

## Use a remote probe over SSH

Put `--remote HOST` first. Install a current Verlet CLI on both machines.
Use an SSH alias or `user@host` that works without a password prompt.
The probe host needs a POSIX-compatible login shell. Check the host key
and authentication with a normal SSH login first.

```sh
verlet --remote bench probes
session=$(verlet --remote bench --chip STM32H723VG --probe "$probe" \
  --elf /home/dev/firmware.elf attach)
verlet --remote bench capabilities --session "$session" --map
verlet --remote bench watch loop.ticks --session "$session" --rate 50 --count 100 --jsonl
verlet --remote bench detach "$session"
```

Set `probe` to a selector from the first command. Use the matching ELF and a
signal from the remote catalog. The daemon on the bench owns the probe and
samples locally. A new SSH connection can join an existing session. All
paths, including recording destinations, refer to files on the bench.
Shell redirection such as `> samples.jsonl` saves the output locally.
To move files between the machines, see [Copy firmware and recordings](#copy-firmware-and-recordings).
Set `VERLET_REMOTE_BIN` locally to the absolute path of the remote executable
if the SSH login cannot find `verlet` on its PATH.

For a read-only agent, keep the session attached and run
`verlet --remote bench mcp --session "$session"` as the stdio server.
The CLI itself has the remote account's normal permissions, including
board control. Use a separate [SSH tunnel](serve.md#external-access) for
the browser. The shortcut forwards standard streams only.

SSH runs in batch mode without a terminal. Remote exit codes and output
pass through unchanged. SSH itself can write plain text to stderr even
with `--json`. After a connection failure, check `verlet --remote bench sessions`
and the target state before repeating a write. The shortcut never retries.

### Copy firmware and recordings

These commands run on your machine and take the host as an argument, not
through `--remote`. Both machines need a CLI that has them.

```sh
elf=$(verlet remote stage bench build/firmware.elf)
verlet --remote bench --chip STM32H723VG --probe "$probe" --elf "$elf" attach
verlet remote fetch bench "$job" -o run.mcap
verlet remote staged bench
verlet remote unstage bench "$sha256"
```

`stage` copies an ELF file, compares its SHA-256 digest on the bench and
prints the path there. The path contains the digest, so another build never
replaces it. `staged` lists these copies. `unstage` deletes only the digests
you name. Do not delete a file that a session or a build still uses.

`fetch` takes the job ID of a recording that has ended, or the path of an MCAP
file on the bench. It refuses a running recording and an existing local file.
It saves nothing if the digest of the copy differs.

`fetch` also writes a manifest to `run.mcap.json`. It holds the host, both
paths, the size and the digest. For a job it adds the session, the end state
and the sample counts. While the session is still attached, it also names the
probe, the chip, the board ID and the build ID. These describe the session at
the time of the copy, so fetch before you detach. A value that Verlet cannot
read is `null`.

No command here writes to, resets or flashes a target, and none retries.

## Share a session between CLI processes

`verlet attach` hands the target to a [service](daemon.md) that keeps it
after the command exits. The command prints a session ID. Any `read` or
`watch` of the same user can then name that session, from any terminal.
Two watches of one signal at one rate share one subscription.
Open the same session in a [local browser](serve.md) with
`verlet serve --session <id>` or connect an [MCP client](desktop-ipc.md#connect-an-assistant-to-a-daemon-session)
with `verlet mcp --session <id>`. Session MCP is read-only. To change a
parameter, use the CLI or [desktop sharing](desktop-ipc.md).

```sh
verlet --mock attach                      # prints a session ID
verlet sessions
verlet watch motor.state --session <id>   # terminal B
verlet watch motor.state --session <id>   # terminal C
verlet read motor.config --session <id> --json
verlet detach <id>
```

A board takes the same [layout options](#inspect-a-hardware-layout) as a
direct command:

```sh
verlet --chip STM32H723VG --probe <selector> --target bench \
  --f32 drive.speed:0x24000000:rad/s:100 attach
```

For firmware with an SDK catalog, let the CLI resolve the live declarations
from the linked image before it connects. Attach the board once.

```sh
verlet --chip STM32H723VG --probe <selector> --elf app.elf attach
verlet capabilities --session <id> --check --json
```

The CLI sends the resolved scalar operations, limits, identity and mailbox
layout. The service checks the layout against the chip before opening the
probe. A firmware image with a build ID publication must match the running
board. Only SDK parameters with a mailbox expose writes. Use the offline
`--elf app.elf capabilities --catalog` to see declarations with no live route.

Add read-only signals from any client with access to the SWD session. Use
the addresses and types from your running image.

```sh
verlet add-signals --session <id> --memory drive.ticks:u32:0x24000008::100
verlet capabilities --session <id>
verlet watch drive.ticks --session <id> --rate 100
```

Repeat `--memory` or `--f32` to add a batch. If one declaration conflicts
or is invalid, none take effect. Resubmitting an identical declaration
reuses the signal. `--json` returns the session and accepted IDs. In Rust,
call `Session::add_probe_signals`, then reopen the session to discover the
new catalog. Existing handles keep their snapshots and watches continue.
The Rust client fetches large catalogs in pages of at most 4 MiB from
one immutable snapshot. Older clients that require a single frame get
`catalog_too_large` if the whole catalog does not fit.

With a watch running, use `verlet diagnostics --session <id>` to compare
requested and effective rates. Add `--json` for scripts. Without a session,
`verlet diagnostics` checks the local [driver build](probe-rs.md#probe-diagnostics)
without opening USB.

Use `verlet detach --session "$session"` or `verlet detach "$session"`.
Check that it succeeded before opening the probe elsewhere.
The service holds the probe until `verlet detach`. A direct command on the
same probe reports `probe_busy` meanwhile. Detach refuses with `busy` while
a client changes board state. Otherwise it finishes active recordings and
waits up to two seconds for the worker to release the device. A recording
error identifies the failed file. With `session_closing`, the session has
ended but the device is still in use. Wait before attaching it again.

`attach` starts the service when
none is running, and the service exits ten seconds after its last session
and client are gone. `attach`, `detach` and `sessions` accept `--json`.
`read` and `watch` print the same text, JSON and JSON Lines with and
without `--session`. A session that is gone reports `unknown_session`.
ELF options belong to `attach`. Commands with `--session` use the live catalog.

The [desktop](desktop.md#share-a-probe-with-the-cli) can join a live CLI
session with `verlet-desktop --session "$session"`. Closing that tab leaves
the session running.

### Inspect a session map

Use the ID from `verlet attach` or `verlet sessions`. Inspecting an existing attachment
doesn't open the probe again, advance an RTT cursor or claim a task reader.

```sh
verlet capabilities --session "$id" --map
verlet capabilities --session "$id" --map --json
```

The [map](session-map.md) contains the session ID, target, typed
`capabilities` and session `actions`. The capabilities array has the same
format as `capabilities --json`. A console can have an empty array and still
offer `read_rtt_up` or `read_serial`. The map requires `--session`. Use `--check`
and `--catalog` separately.

- **Unknown** means the session lacks evidence. For example, the first
  explicit read checks an RTT channel. Reading channel 0 leaves channel 1
  unchecked.
- **Available** means the last check succeeded. An empty buffer can be
  available.
- **Blocked** means a prerequisite is missing. For `trace_busy`, stop the
  current reader first. For `rtt_disabled`, reconnect with `attach --rtt`.
- **Unsupported** means the route cannot perform that action. For example,
  a serial runtime can serve signals without a task profiler.

Refresh the map after another client starts or stops a capture. Execution
checks the current state again.

### Tune and record a shared session

A build with the mock feature includes a writable PI demo. Start it and
capture controller telemetry in a new file.

```sh
session=$(verlet --mock --target pi-demo attach)
verlet record motor.state --session "$session" --rate 100 -o trial.mcap --json
verlet recordings --session "$session"
verlet read motor.config --session "$session" --json
verlet write motor.config '{"kp":1.8,"ki":10}' --expect '{"kp":0.5,"ki":10}' --session "$session" --json
job=...  # Copy the job ID printed by record
verlet recordings --session "$session" --stop "$job"
verlet detach "$session"
verlet replay trial.mcap --instant --jsonl
```

Use the job ID printed by `record`. Give each trial time to finish before
editing and before stopping. In another terminal, run
`verlet journal --session <id> --jsonl` before the write to follow new
dispatches. The first line confirms the reader is open. A slow reader gets
a `missed_writes` record. Use `--count N` to limit writes and loss records.

On hardware, use a writable SDK parameter from the session catalog.
`verlet write gain.kp 1.8 --expect 0.5 --session <id>` requires a fresh
match. A verified result includes readback. A conflict changes nothing.
If a reply is lost, check the current value and journal before deciding
what to do. Session writes cannot turn an ordinary memory watch into an
editable parameter.

For an exposed procedure use `verlet invoke <capability> <input> --session <id>`.
The operation must have a live binding. Use a scalar or a complete JSON
object or array for the declared input. The Rust API preserves the same
types and supports versioned [parameter snapshots](daemon.md#writes-parameters-and-the-journal).

## Design and reference

- [Architecture and platform priorities](architecture.md)
- [MCAP recording and playback](recording.md)
- [Desktop application](desktop.md), [state history](states.md) and [3D model](model.md)
- [Persistent workspaces](workspaces.md) and [chart interactions](charts.md)
- [Parameter tuning](parameter-tuning.md)
- [Compare tuning runs](tuning-experiments.md)
- [Derived signals and transforms](derived-signals.md) and [multi-input formulas](multi-input-formulas.md)
- [Host session runtime](runtime.md)
- [Session ownership and the internal provider boundary](sessions.md)
- [Live memory watches with probe-rs](probe-rs.md)
- [ELF and DWARF signal discovery](elf.md)
- [Shared subscriptions and the mock sampling loop](subscriptions.md)
- [Devices, bindings and capability discovery](capabilities.md)
- [Operation failures and sample gaps](failures.md)
- [Rust firmware declarations, scalar mirrors and parameters](firmware-sdk.md)
- [Apply a checked firmware write on the control tick](firmware-sdk.md#carry-requests-over-your-own-transport)
- [Proposed firmware declarations in Rust and C](firmware.md)
- [Firmware resource limits and Fleet H7 targets](firmware.md#firmware-resource-limits)
- [Types, values and recordings](types.md)
