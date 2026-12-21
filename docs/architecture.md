# Architecture

## Current implementation

Each `MockTarget` or [`ProbeTarget`](probe-rs.md) holds one [session owner](sessions.md).
An open returns
a cloneable handle with an immutable catalog snapshot. Sessions on that
target share live routes, a driver and a subscription registry. A watch
can outlive the handle that created it. Dropping the target disconnects
the owner and releases callbacks while readers drain buffered events.

The [recorder](recording.md) consumes independent watches in the same process.
Playback reads a local file into a read-only timeline. It has no attachment,
probe handle or write path.

### Catalog and runtime

`Catalog` stores validated declarations independently of live connections.
`Catalog::runtime` selects explicit pairs of capability ID and operation.
The resulting catalog can build a self-contained type table with `schema()`.
The mock uses the same operation selection when registering callbacks with
`MockTarget::add_capability`. Unselected operations have no live bindings.

The Rust session API checks complete write inputs and procedure arguments
against the declared types and limits before calling a mock handler. A procedure
can return an invocation ID to acknowledge acceptance. Tracking completion and
loading declarations from firmware artifacts remain future work.

### Bindings and time

[Watch resolution](capabilities.md#resolving-an-operation) selects one binding
before the connection attaches a reader. The connection shares a subscription
by runtime entry, binding ID and rate. Both polling and incoming frames publish
validated parent values or gaps into bounded history. Each watch selects its
own fields. The binding identifies the acquisition method and clock.

The mock models one host and one target clock domain per connection. The
mock clock drives polls and scheduled frames in either domain. External frames carry
their own timestamps. The core does not synchronize the two clocks or infer
loss from timestamp spacing.

### Polling

With a manual mock, `MockTarget::advance_us` advances time. `MockTarget::sample_due`
samples due subscriptions at the current target time. A generator receives
microseconds. Reads, polls and scheduled mock frames share an observation
until the cache changes. Advancing time clears cached observations.
So does a write or invocation that succeeded or may have changed the target.
Local validation failures and explicit rejections preserve cached observations.
Overriding a signal or clearing its override invalidates just that observation.

The first mock watch starts a schedule at the current target time. A compatible
watch joins at the first unclaimed deadline at or after its start time.
Each watch numbers its events from zero. `MockTarget::next_due_us` tells the
driver when to sample. `Watch::next_due_us` tracks that reader's next
unread position, which may already be in the buffer. `Watch::poll` returns
one buffered event or `Ok(None)` when caught up.

For automatic acquisition, `Runtime::attach_mock` transfers the configured
target to a worker. Each client can open the same session ID. The worker
paces virtual deadlines and sleeps when idle. Readers use `Watch::poll` or
`Watch::recv_timeout` to drain the same cursor.

The desktop shares one runtime across tabs. It can [add RAM signals](runtime.md)
to a managed SWD session while desktop and recording readers keep sampling.
Each live CLI command owns a fresh in-process runtime. A managed probe
worker alternates queued reads and [batches of due RAM polls](runtime.md#probe-io)
on a monotonic host clock. Equal-rate watches share a time grid so adjacent
words can travel in one transfer even when the watches started at different times.
With `--mock` the worker generates demo telemetry on the same virtual clock
as polls. The CLI reads events
from its watch. A blocked pipe can cause a buffer overrun for that reader.
Sharing a target across processes remains a later milestone.

### Source failures

| Source result | Read | Watch |
| --- | --- | --- |
| `SourceError::Gap` | Returns `sample_gap` | Emits a gap and continues at the next deadline |
| `SourceError::Failed` | Returns `source_failed` | Reports the failure once and stops |
| `SourceError::Disconnected` | Returns `disconnected` | Ends all watches on that target |
| Invalid result shape | Returns `invalid_result` | Reports the failure once and stops |
| Selected element temporarily absent | Returns `element_absent` | Emits a gap for this selection and continues |

A disconnected mock target stays disconnected. Each watch drains retained
events before reporting its terminal error once. The CLI preserves earlier
records and reports the terminal error on stderr.
See [operation failures and sample gaps](failures.md) for the
dispatch rules and the difference between rejection and a lost reply.

## Tier 1

Support Windows, macOS and Linux from the first working session.

- **[Desktop](desktop.md)** uses RXUI and wgpu for native panels, plots and the capability tree.
- **CLI** prints tables and trees for people, JSON for single results and JSON Lines for
  streams. Scripts get stable error codes, timeouts and bounded captures.
- **Rust API** exposes the same operations to applications and tests. An MCP adapter gives
  agents access to those operations with read-only access by default.

## One owner per connection

The [host session runtime](runtime.md) manages probe and mock owners in process
and drives acquisition independently of readers. Later, an on-demand local
service, `verletd`, will host the runtime for clients in separate processes.
The desktop, CLI and MCP adapter share a typed client API. Local requests use Unix domain
sockets on macOS and Linux and named pipes on Windows.

### Proposed agent access

Start with a read-only snapshot of the selected desktop tab. A user asking
“why is this chart flat?” needs the displayed time range, freeze or replay
state, trace visibility, units, sample times and gaps. A fresh target read
cannot describe a frozen chart. Include the capture time and distinguish
the displayed samples from the latest live values.

- The desktop owns view state. Give each open tab an opaque, instance-scoped
  handle. Resolve requests against that handle even if the user switches
  tabs. Reject stale handles. Keep chart edits and navigation in the desktop.
- The [runtime](runtime.md) owns acquisition. A desktop snapshot reads
  existing history without attaching, changing the polling rate or creating
  a watch. Bound history queries by time and sample count. Report gaps,
  truncation and exact typed values through the same API as the CLI.
- Expose that API over local IPC only when sharing is enabled. Limit it to
  the current user and the tabs they share. Start with a CLI inspector and
  a [stdio MCP adapter](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
  for listing shared views, inspecting one view and querying its history.
  Keep probe administration, arbitrary memory reads and writes out of this
  interface. The adapter never opens the probe itself.
- Reserve `verlet://` links for navigation. For example,
  `verlet://show/<view>/chart/<chart>` could focus an existing chart.
  A missing destination should produce an explanation. A link cannot
  grant access, open arbitrary files, attach hardware or apply edits.
  Later, an agent could propose a chart change for review in the desktop.

The session combines compatible watches, samples once and distributes the results to clients.
A slow plot may skip frames. Recordings must report any missing samples. Flashing and core
control require exclusive access. A busy probe stays with its current owner.

Keep the host API separate from the compact, bounded firmware protocol. The host can resolve
ELF/DWARF symbols and replay recordings without firmware support. The optional `no_std` SDK
can describe the full [capability catalog](capabilities.md) in the ELF.
Firmware authors [select which operations](firmware.md#what-happens-at-runtime)
the runtime advertises and handles for each capability. The
[firmware resource limits](firmware.md#firmware-resource-limits) cover flash,
queue capacity and the time available on a control tick.

### Sharing a subscription

Rust clients in one process can [share a subscription](subscriptions.md).
A plot of the speed field and a capture of the whole
`motor.state` record at 100 Hz use one source subscription. The session
acquires and validates the parent record once. Each watch owns its selection
and cursor in bounded host history.

A late acquisition can affect every reader. A slow reader can lose buffered
observations without delaying another client. Dropping the final watch stops
the source. See [driving the mock](subscriptions.md#driving-the-mock) for
an example with two clients.

## Core responsibilities

Providers discover capabilities, supply bindings and decode [typed values](types.md).
The session checks access, chooses a binding and schedules I/O. The connection
driver executes device requests for all providers sharing the interface.
Clients consume the same schema and samples whether they come from hardware or a recording.

Start with built-in support for a simulated device, probes and serial ports.
The [probe-rs driver](probe-rs.md) owns the probe and reads declared RAM
addresses. [ELF and DWARF discovery](elf.md) resolves typed memory reads on
the host. Defer core control and the external plugin API.

## First milestone

Start with a [desktop plot](desktop.md) and an independent Rust reader in one process.
Check that closing either reader leaves the other running. Repeat with live memory
through probe-rs. Connect a separate CLI process once the local service is available.
Then decode a framed serial stream and replay it without any hardware connected.

## Later targets

- **Browser** uses [WebUSB] for a vendor-specific instrumentation interface. Web Serial is
  an option for boards exposing a serial port.
- **VS Code** uses the Verlet client API. Defer debugger integration until we can coordinate
  probe ownership with the active debug adapter.
- **Network** uses DNS-SD over mDNS for local discovery and a separate authenticated connection.

[WebUSB]: https://developer.mozilla.org/en-US/docs/Web/API/USB
