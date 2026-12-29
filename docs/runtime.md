# Host session runtime

The [Rust runtime](../crates/verlet-core/src/runtime.rs) manages mock, SWD
and serial connections within one process. It schedules polls and generated
frames and delivers external frames. The [daemon](daemon.md) shares a
runtime across processes.
[Firmware runtime exposure](firmware.md#what-happens-at-runtime)
still determines which operations firmware offers.

The first use case is a recorder and a plot watching the same signal. The
recorder can block on a file write. The plot can repaint at 60 Hz. Neither
controls the 100 Hz acquisition schedule. Closing the plot leaves the recorder
running. Closing the connection ends both watches.

## Who controls the connection

| Object | Responsibility |
| --- | --- |
| `Runtime` | Owns the in-process registry. Attaches targets, starts workers and requests shutdown. |
| `Client` | Cloneable access to discovery, live session summaries and `open(id)`. Holds a weak reference to the registry. |
| `SessionId` | Identifies one attachment for its entire lifetime, shared by all clients. |
| `SessionOwner` | Existing private owner of the catalog, driver and subscriptions for one connection. |
| `Session` | Existing cloneable operation handle with an immutable catalog snapshot. |
| `Watch` | One reader's cursor, selection and delivery state. It can outlive its `Session`. |

Keep the runtime explicit. An application can own one, a test can create
two, and a future local service can host one. Client handles cannot detach
other clients or keep the runtime alive. Opening a session grants access to
its exposed operations, including any permitted mutations.

### Rust API

This example uses a configured mock with a polled signal. Both readers join
the same schedule. A reader that joins after the first claim starts at the
next eligible slot.

```rust
let runtime = Runtime::new();
let id = runtime.attach_mock(board)?;
let recorder = runtime.client();
let desktop = runtime.client();
let mut capture = recorder.open(id)?.watch(&speed, 100)?;
let mut plot = desktop.open(id)?.watch(&speed, 100)?;

// In the recorder thread, wait for data or a shutdown check.
let received = capture.recv_timeout(Duration::from_millis(250))?;
// In the UI, drain available events on a frame budget.
let event = plot.poll()?;
drop(plot);

// Only the administrator closes the shared connection.
runtime.detach(id)?;
runtime.shutdown()?;
```

`Runtime::attach_mock` takes ownership of the mock and seals its catalog.
Existing handles and watches stay valid. `Session::id()` returns `Some(id)`
after handoff and `None` on a direct target. For [SWD](probe-rs.md), pass a validated
`ProbeLayout`, selector, clock and mode to `Runtime::attach_probe`. Use
`SwdSpeed::Auto` and `AttachMode::MemAp` for the desktop and CLI defaults.
The direct `ProbeTarget` API remains synchronous.

With the `serial` feature, `Runtime::attach_serial(target, path, baud)`
opens the port and discovers the board's catalog on a worker thread.
For a custom byte pipe, enable `link` and use `Runtime::attach_link`.
The worker renews the lease while a session is open, even between
watches. See the [serial guide](guide.md#connect-over-serial) for a CLI
session that shares this worker across clients.

`Runtime::add_probe_signal(id, signal)` validates and appends a RAM declaration
under the same session ID. It returns a current session handle. New opens
see the updated catalog, while existing handles keep their snapshots and
readers. An identical declaration reuses its routes. Conflicting IDs fail.
For a workspace, use `Runtime::add_probe_signals(id, signals)` to validate
the full set before publishing any new routes. A failed validation leaves
the catalog unchanged. Removing a watch releases its reader. Up to 4,096 declarations remain
available until detach, including signals with no active readers.

## Discovery and identity

- `Client::sessions()` returns `SessionInfo` snapshots in attachment order,
  including connections that are closing.
- `Client::targets()` pairs each running target with its session ID.
- `Client::devices()` pairs each managed connection with its ID.
  It never enumerates USB devices. Direct probe discovery remains available
  through `ProbeSelector::list()` with the optional probe feature.

**Attach creates. Open shares.** Two mocks named `bench` can coexist.
`Client::open(id)` requires an explicit attachment. A session ID combines a
process-local runtime number and a monotonically allocated attachment number.
Foreign and retired IDs return `RuntimeError::UnknownSession`. The ID is
valid only in this process. A future service needs its own instance identity
to reject stale requests across restarts.

## Lifetime and failures

| State | What clients can do | Transition |
| --- | --- | --- |
| Running | Open handles, inspect the catalog and use exposed operations. | Explicit detach, runtime shutdown, driver loss or worker failure starts closing. |
| Closing | Drain buffered events. Reject new opens and work. | Retire the ID after device cleanup and release. |

The runtime registers a worker before starting setup. Discovery sees the
session only after setup succeeds. Shutdown wakes callers waiting for setup
and prevents late publication. The worker releases any acquired interface
before it exits. The registry lock never spans callbacks, teardown or a
thread join. A concurrent close can disconnect a newly opened handle.

The registry keeps a session snapshot for opens, a shutdown signal and
the worker handle. Each worker owns the connection and its scheduler. Workers hold no strong runtime reference.

Dropping the last watch stops its subscription. Dropping the last client
leaves the attachment available until the runtime closes it. The standalone
CLI owns a short-lived runtime and shuts it down on exit. A persistent
`attach` command needs a longer-lived host such as `verletd`.

`detach(id)` requests close and wakes waiters. It is idempotent while closing.
Opening a closing attachment returns `session_closing`. After retirement,
the same ID returns `unknown_session`. Reconnection requires a new attachment,
discovery and watches.

Explicit `shutdown(&self)` permanently stops the runtime and requests close on
every attachment before joining workers. It can race setup on another thread.
Subsequent calls return `RuntimeError::Stopped`. A worker never joins itself. A panicking
worker disconnects its readers and retires its ID. Shutdown reports the
first observed worker panic. Dropping the runtime requests close without
joining. Clients then return `RuntimeError::Stopped`.

Registry operations return `RuntimeError`. Open handles keep the existing
[operation failures](failures.md). Readers drain history, receive one terminal
error and then see the end of the watch.

## Scheduling and delivery

One worker per managed connection sleeps on a condition variable. A slow
callback on one target cannot stall another worker. The existing
[subscription registry](subscriptions.md) remains the only source of
deadlines, reader counts and history.

1. Under the session lock, check for close and the earliest
   unclaimed deadline. With no work, wait until the deadline or a change.
   Subscription changes and session close wake the worker. Recheck the
   earliest deadline after every wake.
2. [Reserve, execute and publish](sessions.md#scheduling-and-shutdown)
   using the existing subscription instance IDs. Never calculate acquisition
   time from a reader's `Watch::next_due_us()`. That can point into history.
3. Wake all affected readers on publication, gaps, terminal errors and close. A blocked
   consumer never holds up acquisition. Keep one bounded history per
   subscription. A slow reader sees its own overrun.

`Watch::poll()` stays nonblocking. `Watch::recv_timeout(duration)` returns
`Result<Receive, Error>` with `Receive::Event(WatchEvent)`, `TimedOut` and
`Closed`. Both calls consume the same cursor. Check unread history and
terminal state under the same lock used to enter the wait. Use a monotonic
deadline across spurious wakes. A timeout consumes nothing. Once the final
error has been delivered, further waits return `Closed` immediately. A
finite schedule also closes after its last published slot has drained.
An absent deadline alone cannot signal completion. A stream can still
publish and a claimed poll can still be in flight.

Use separate wakeups for workers and readers. Otherwise a new watch could
wake a waiting consumer while the worker sleeps past the new deadline.

### Mock time and streams

Retain direct `MockTarget` use for manual tests. Moving it into the runtime
transfers control of its clock. Pace the managed mock against a monotonic
host clock, stepping virtual time to the next simulated deadline. Freeze
virtual time when idle. For example, a fresh 100 Hz mock produces samples
at 0, 10,000 and 20,000 microseconds. On wake after a host stall, resume from the next
simulated step without a burst of catch-up frames. This preserves the
demo's exact timestamps. Real hardware uses elapsed time instead.

Mock reads and callbacks keep their existing synchronous behavior. A
generator can read another signal. Queuing that read to the same worker
and blocking for it would deadlock. Keep the existing recursion guard.

An incoming stream has no polling deadline. Use `runtime.mock_stream(id, &watch)?`
to obtain a producer for an existing managed stream. The producer remains
scoped to that subscription. Incoming frames do not advance virtual time.

The [demo](../crates/verlet-core/src/demo.rs) opts `motor.state` into
[scheduled telemetry](subscriptions.md#scheduled-mock-streams). The stream
start hook gives one producer to each active subscription. Its deadlines
participate in the same scheduling pass as polls. The last detach drops
the producer. Compatible readers share a history and retain separate cursors.

### CLI

The [CLI](../crates/verlet-cli/src/main.rs) distinguishes USB probe enumeration
from declared targets. The [hardware commands](../crates/verlet-cli/src/hardware.rs)
check the layout, requested operation, selection and rate before opening
a device. Each read or watch opens a managed session. The demo requires
the `mock` feature and `--mock`. The CLI rejects ambiguous target names.

A watch writes the header, waits with `recv_timeout` and flushes each event.
A timeout leaves the capture running. A slow pipe can cause a reader-local
`buffer_overrun`. Reaching the requested count, Ctrl-C or a broken pipe ends the
watch and shuts down the runtime. The [JSON and JSON Lines formats](types.md#host-output)
stay the same.

### Probe I/O

The [probe worker](../crates/verlet-core/src/owner/worker.rs) opens, uses
and closes the backend. A process-wide lease excludes another owner of
the same interface, including a direct `ProbeTarget`. During teardown the
lease remains held until the backend closes.

Each managed probe accepts 32 pending requests in FIFO order plus
one active transfer. The next request fails with `queue_full` before dispatch.
The worker opens a memory interface on first use and keeps it across
transfers. Each one-shot read fetches fresh data. When both classes are
ready, the worker alternates one queued request with one polling turn.

A [checked RAM edit](parameter-tuning.md#edit-a-scalar-in-ram) uses the same
queue. Its baseline read, store and verification read each take a turn.
The session reserves the capability while the edit runs. Polls can run
between those turns. A store never participates in a read batch or retry.

The worker picks the oldest deadline and rotates through ties. It gathers
only due watches and reads each distinct payload word once per batch.
The [planner](../crates/verlet-core/src/probe/ram.rs) groups consecutive
addresses into blocks of up to 128 words within one RAM region and one
1 KiB address page. The [patched driver](probe-rs.md#driver-source) can
send multiple independent packets for a block. For sparse layouts on
CMSIS-DAP, the worker sends up to 64 explicit addresses in a turn. No
transfer covers the holes between them. Other backends keep contiguous
blocks and separate polling turns for scattered addresses. Pointer chains
run separately.

[Guarded payloads](elf.md#guarded-reads) that fit with their tags in one
word can join ordinary batches. Other payloads share a batch only when
their ordered tag addresses, types and conditions match. One worker turn
includes the checks before and after the payload. Each per-word retry
repeats the checks.

Use `Session::read_many` for independent one-shot reads. It checks every
binding first, preserves caller order and repeats results for duplicate
IDs. Groups of up to 64 requests can use one queue slot and one batch.
Groups that include a pointer or cannot fit one batch use individual reads.
An error discards the returned group. Separate `Session::read` calls always
issue separate requests.

The worker decodes each value from the returned words. All values in the
batch share a host completion timestamp. Firmware can update memory during
the transfer, so the values can belong to different target ticks.
Late polls report [skipped slots](subscriptions.md#joining-a-running-schedule).

If a multiword poll fails without losing the connection, the worker
reopens the port and retries each distinct word separately.
Only watches on a failing word count that poll toward the
[read failure limit](failures.md#reads-and-watches). A decode error such as an invalid boolean
affects only that value. A CMSIS-DAP packet error during a batch can leave
USB replies out of sync. The worker discards that handle before any further transfers.

Closing releases waiting readers, including the caller of an in-flight read.
The worker discards late results. A synchronous USB call must return before
the worker can finish teardown and `shutdown()` can finish joining it.

### Recovering a managed probe

A lost link pauses acquisition for up to one second.
Recovery requires MEM-AP, a probe serial number and a previously verified
[build and nonzero boot ID](firmware-identity.md).
Other attachments close on transport loss.

The worker keeps the lease and its cross-process lock.
It waits 25 ms before reopening the same selector.
Later waits double up to 200 ms.
The worker uses the same chip sequence, access port and driver-reported clock.
It never enters Debug mode or requests a halt or reset.
Two new identity reads must show the original build and boot with a changing heartbeat.
The worker checks the heartbeat every 5 ms on the reopened link.
A different build or boot closes the session immediately.
The deadline includes identity checks.
A synchronous driver call can delay cancellation or teardown.

During recovery, firmware health shows `Unavailable`.
One-shot reads report a source gap.
The worker cancels pending edits and refuses new ones.
A dispatched store with a lost reply reports `outcome_unknown`.
Recovery never replays a write.
Read a fresh baseline before editing again.
Closing the owner or requesting board control or flash during recovery ends the session.

On confirmation each affected subscription publishes one `sample_gap`
with reason `probe link lost`.
The gap covers every unpublished slot through confirmation.
The next poll keeps its original deadline.
Watches and recordings keep their cursors.
If confirmation times out, readers drain earlier events and receive `disconnected` once.

## Verification and remaining work

The [runtime tests](../crates/verlet-core/tests/runtime.rs) cover independent
clients, overlapping target names, blocked callbacks, stream delivery, shutdown
and worker failure. The [owner tests](../crates/verlet-core/src/owner/tests.rs)
advance simulated elapsed time to check idle wakeup, changing deadlines, host
stalls and reader-local overruns.

The [probe tests](../crates/verlet-core/src/probe/tests.rs) exercise both fake
backends, queue pressure, scheduling order, shutdown during setup and I/O,
lease release and reconnection. Physical [board checks](probe-rs.md#acceptance-checks)
remain open.

The next host milestone is `verletd` for separate processes. Map client loss
to dropping that client's handles. Give attach and detach explicit administrative
access.
