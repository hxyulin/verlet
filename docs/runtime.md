# Host session runtime

The [Rust runtime](../crates/verlet-core/src/runtime.rs) manages mock
connections within one process. It schedules polls and generated frames,
and delivers external frames. The CLI uses this runtime for live commands.
Managed probes and the local service are planned.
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
after handoff and `None` on a direct target. A [probe target](probe-rs.md)
still uses its own synchronous driver.

## Discovery and identity

- `Client::sessions()` returns `SessionInfo` snapshots in attachment order,
  including connections that are closing.
- `Client::targets()` pairs each running target with its session ID.
- `Client::devices()` pairs each managed virtual connection with its ID.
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

The runtime publishes a session after the worker starts. Setup failure
publishes nothing. The registry lock never spans callbacks, teardown or a
thread join. A concurrent close can disconnect a newly opened handle.

The registry keeps a session snapshot for opens, a shutdown signal and
the worker handle. Each worker takes the existing `SessionOwner` from its
mock. Workers hold no strong runtime reference.

Dropping the last watch stops its subscription. Dropping the last client
leaves the attachment available until the runtime closes it. The standalone
CLI owns a short-lived runtime and shuts it down on exit. A persistent
`attach` command needs a longer-lived host such as `verletd`.

`detach(id)` requests close and wakes waiters. It is idempotent while closing.
Opening a closing attachment returns `session_closing`. After retirement,
the same ID returns `unknown_session`. Reconnection requires a new attachment,
discovery and watches.

Explicit `shutdown()` consumes the runtime and requests close on every
attachment before joining workers. A worker never joins itself. A panicking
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

The [demo](../crates/verlet-cli/src/demo.rs) opts `motor.state` into
[scheduled telemetry](subscriptions.md#scheduled-mock-streams). The stream
start hook gives one producer to each active subscription. Its deadlines
participate in the same scheduling pass as polls. The last detach drops
the producer. Compatible readers share a history and retain separate cursors.

### CLI

The [CLI](../crates/verlet-cli/src/main.rs) attaches one demo target and uses
`Client::targets()` for discovery. Live commands open the matching session ID.
If two sessions share a target name, the command reports `ambiguous_target`.
`capabilities --catalog` reads the full declaration set before attachment.

A watch writes the header, waits with `recv_timeout` and flushes each event.
A timeout leaves the capture running. A slow pipe can cause a reader-local
`buffer_overrun`. Reaching the requested count or closing the pipe drops the
watch and shuts down the runtime. The [JSON and JSON Lines formats](types.md#host-output)
stay the same.

### Probe I/O

Managed probe I/O is planned. Reserve the physical interface before opening
it and reject competing attachments. A worker will open, use and drop the
selected backend. Keep both [attachment modes](probe-rs.md) explicit.
Queue one-shot reads in a
bounded mailbox. Execute due polls directly on the worker using the same
validated memory plans. Never send a synchronous request back to that worker.

When both classes are ready, alternate a queued read with a due poll,
rotating among due subscriptions. Recheck close and liveness between
transfers. Reject a full mailbox before dispatch. Closing must wake the
worker even when the mailbox is full. Measure completed transfers on the
host clock and [report skipped slots](subscriptions.md#joining-a-running-schedule)
instead of replaying missed hardware reads.

## Verification and remaining work

The [runtime tests](../crates/verlet-core/tests/runtime.rs) cover independent
clients, overlapping target names, blocked callbacks, stream delivery, shutdown
and worker failure. The [owner tests](../crates/verlet-core/src/owner/tests.rs)
advance simulated elapsed time to check idle wakeup, changing deadlines, host
stalls and reader-local overruns.

1. Add managed probe I/O using both fake-probe paths. Test queue pressure,
   fairness, shutdown during setup and I/O, and lease release.
2. Host the runtime in `verletd` for separate processes. Map client loss to
   dropping that client's handles. Add explicit administrative access for
   attach and detach.
