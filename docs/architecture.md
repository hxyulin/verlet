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

The desktop uses a local runtime by default. It can also [join a daemon
session](desktop.md#share-a-probe-with-the-cli) or create a private one.
Both paths can [add RAM signals](runtime.md) while readers keep sampling.
CLI commands can open their own runtime or use a service session. A managed probe
worker alternates queued reads and [batches of due RAM polls](runtime.md#probe-io)
on a monotonic host clock. Equal-rate watches share a time grid so adjacent
words can travel in one transfer even when the watches started at different times.
With `--mock` the worker generates demo telemetry on the same virtual clock
as polls. The CLI reads events
from its watch. A blocked pipe can cause a buffer overrun for that reader.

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
- **Rust API** exposes the same operations to applications and tests. The MCP adapter gives
  agents access to measurements, navigation and chart edits on a shared desktop.

## One owner per connection

The [host session runtime](runtime.md) manages probe and mock owners in process
and drives acquisition independently of readers. The on-demand local
service [`verletd`](daemon.md) hosts the runtime for clients in separate processes.
The CLI, desktop and [read-only MCP adapter](serve.md#mcp-session-tools)
can open daemon sessions. Local requests use Unix domain sockets on macOS
and Linux and named pipes on Windows. The browser gateway uses the same local endpoint.

### Desktop snapshots and agent access

The [desktop snapshot](desktop.md#share-a-desktop-snapshot) reports what a
tab displays, including the difference between frozen traces and the latest
watch values. Each open view has its own opaque ID, even when two tabs
share a session. The in-process reader resolves that ID after a tab switch
and rejects a closed view. Background views can retain older readings.
The clipboard action requires the view to still be selected.

The [local inspection guide](desktop-ipc.md) covers sharing, discovery,
the CLI and MCP tools, captured chart analysis and desktop commands.

- Apply commands on the desktop UI thread. Resolve the addressed tab again
  before each command and require selection for edits. Workers analyze immutable
  captures without holding the history store lock.
- The [runtime](runtime.md) owns acquisition. A desktop snapshot reads
  existing history without attaching, changing the polling rate or creating
  a watch. Bound history queries by time and sample count. Report gaps,
  truncation and exact typed values through the same API as the CLI.
- One switch enables local IPC for all current and future tabs in a desktop
  instance. Sharing starts off. The CLI inspector and stdio MCP adapter use
  the same typed client. A new watch uses an existing session and can increase
  probe traffic. Clients can explicitly [apply parameters](parameter-tuning.md)
  through a declared write handler, including a RAM edit enabled in the
  desktop. They cannot open a probe or choose new memory addresses.
- Reserve `verlet://` links for navigation. For example,
  `verlet://show/<view>/chart/<chart>` could focus an existing chart.
  A missing destination should produce an explanation. A link cannot
  grant access, open arbitrary files, attach hardware or apply edits.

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

The [firmware runtime](firmware-runtime.md#implementation-status) exposes
typed scalar reads and watches over a byte pipe. The host and firmware
tests use an in-memory pipe with USART framing. The
[serial driver](guide.md#connect-over-serial) runs on a daemon worker.
Firmware can use the [Embassy task](firmware-runtime.md#embassy-integration). [Passive CAN inspection](can.md#stage-1-status)
captures and decodes a virtual bus independently of the runtime.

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
the host. [Board control](board-control.md) and [inspection](debug-inspection.md)
take a short exclusive lease on a free probe. A live session never hands
its probe to those operations. The external plugin API remains future work.

## First milestone

Start with a [desktop plot](desktop.md) and an independent Rust reader in one process.
Check that closing either reader leaves the other running. Repeat with live memory
through probe-rs. Connect a separate CLI process once the local service is available.
Then decode a framed serial stream and replay it without any hardware connected.

## Later targets

- **Browser** already supports [offline replay](web.md). The
  [live viewer](serve.md) connects to a CLI gateway on the probe host over
  localhost. Direct [WebUSB] and Web Serial access can
  follow for boards with a compatible firmware interface.
- **VS Code** can host the RXUI canvas in an editor and use a native Verlet
  process for session access. See the [extension design](vscode.md) for
  desktop parity, remote workspaces and probe ownership.
- **Network** uses DNS-SD over mDNS for local discovery and a separate authenticated connection.

[WebUSB]: https://developer.mozilla.org/en-US/docs/Web/API/USB
