# Session ownership and the internal provider boundary

The host implements one open connection per `MockTarget` or [`ProbeTarget`](probe-rs.md).
The [owner](../crates/verlet-core/src/owner.rs) and [operation plans](../crates/verlet-core/src/provider.rs)
are private to `verlet-core`. The current probe driver serializes memory
access in process. The [host runtime](runtime.md) manages probe and mock acquisition
and client lifetimes in process. The [daemon](daemon.md) shares that runtime
across clients, including [RTT consoles](guide.md#read-an-rtt-console).
The [session map](session-map.md#ownership-and-refresh) describes
how to discover these features without starting a reader.

## One owner per open interface

In the proposed typed RTT runtime, a plot watches the `speed` field of `motor.state`. A recorder
watches the whole record through RTT at the same rate. The CLI reads a
symbol through SWD. The two watches share one subscription. The symbol
read uses another binding. All three use the same open probe.

Use the physical interface that must be opened exclusively as the ownership
boundary. A probe's debug interface can carry both memory access and RTT.
Its serial interface may open independently. The public `Connection`
describes a route. Neither that description nor a `TargetId` uniquely
identifies an open interface. Two mock boards named `bench` stay independent.

| Object | Responsibility | Lifetime |
| --- | --- | --- |
| `SessionOwner` | Controls one open connection and its driver. Publishes catalog snapshots and initiates shutdown. | A single owner held by a direct target or the runtime worker. |
| `Session` | Gives a client an immutable catalog snapshot and access to shared state. | Cheap to clone. A later open can see new entries. |
| `Watch` | Holds a resolved binding, selection and independent cursor. | Can outlive the session handle that created it. |
| Producer | Delivers observations to one subscription instance. | Never counts as a reader or keeps the device open. |

Cloning a session or calling `MockTarget::open` again never opens a second
device. Dropping the final reader stops its subscription. The owner can
continue to serve reads and other subscriptions. Dropping the owner
disconnects the instance even if clients retain handles. A reconnect creates
fresh state and requires fresh discovery. Moving a probe to another board
also invalidates all old routes and write permissions.

The probe driver reserves the selected interface before opening it. Call
`ProbeTarget::open` to share that owner. A second `ProbeTarget::attach` on the
same selector fails while it is busy. Runtime clients share either kind of
attachment by opening its session ID. The managed probe worker holds the
reservation until it has released the interface. [Board control](board-control.md)
and [debug inspection](debug-inspection.md) acquire the same reservation
for a single operation on a free probe. They report `probe_busy` while a session owns it.
This includes other Verlet processes running as the same user with the
new probe lock. Stop older versions and other debuggers separately.
After changing firmware, open a fresh session and rediscover its catalog.

### Board tools on an open session

`Session::board` runs the same operations on the session's own probe. Each
request is an exclusive turn on the probe worker, so it never opens a second
connection. Due polls run between turns.

A reset, a run after `reset-halt` and a flash start a new boot. On a physical
board the worker then disconnects every client first. It keeps the reservation
until the operation is finished, so no other process can take the probe in
between. The caller gets its result after the probe is free. A simulated board
stays connected.

In the daemon, every client with a handle can inspect. A change needs the
right to detach the session, and none starts while the session is being recorded.

## What crosses the boundary

**Providers describe operations and translate data.** A provider contributes
a capability declaration, its exposed operations and a binding paired with
an executable plan for each route. For example, a symbol provider supplies
an address, size and decoder. The RTT reader supplies channel bytes
through the same driver. A provider can contribute metadata alone.

**The session owns policy and delivery.** It validates registrations,
resolves bindings, checks access, schedules polls, shares subscriptions,
validates logical values and selects fields. It owns bounded history, gap
accounting and terminal errors. A client never receives a device handle.

**The driver owns I/O.** It is the only code that touches the open device.
It executes prepared work, services incoming data and reports failures.
On a probe, a single worker can interleave bounded memory reads and RTT
drains. It must yield between batches so continuous RTT traffic cannot
starve a read. A provider cannot open a second probe or recursively submit
work to the worker that is executing it.

For example, a symbol read resolves to a memory range and a decoder. The
driver reads the bytes using its probe handle. The provider decodes the
bytes into a `Value`. The session checks the declared output and applies
the selection. An RTT console uses that same handle and sends bytes
to each reader. The CLI and desktop decode defmt frames locally. The driver never sees a field selector.

Registration pairs each binding with one variant of the private `Plan` enum.
A stream provider supplies a start callback that receives a producer,
the requested rate and the start time. The returned handle belongs to the
subscription. An external stream can register a stop callback. A scheduled
mock stream carries a sample callback and its next deadline. Tests can
supply external frames through `MockTarget::stream` or `Runtime::mock_stream`.

| Plan | Session supplies | Provider returns |
| --- | --- | --- |
| Read | Resolved route | Timestamped parent value or source error |
| Poll | Resolved subscribe route and claimed deadline | Timestamped parent value or source error |
| Stream | Resolved subscribe route, rate and scoped producer | Start result, then timestamped parents, explicit loss ranges or terminal failure |
| Write | Resolved route and validated replacement value | Acknowledgement or `CallError` |
| Invoke | Resolved route and validated argument | Declared result or `CallError` |

Read and poll can reuse a generator or a decoder. Each still requires its
own exposed operation. A poll uses the actual observation time for a sample.
A missed slot uses its deadline, [bounded below by the last observation](subscriptions.md#bounded-delivery).
A stream supplies its own time.
`Reading::clock` identifies the clock for each one-shot timestamp. Probe
reads and polls use host observation time after the memory transfer.

### Registration and resolution

Publish immutable entries. Pair each public binding with a private
`RouteId` that selects a plan in the live connection. Keep executable plans
and callbacks out of the snapshot. Resolve once to the exact route that
passed the checks. Dispatching by capability alone would lose the distinction
between `mock` and `telemetry` on `motor.state`.

Use a separate `SubscriptionId` for each start on a route. A producer holds
a weak reference to that connection's state and the subscription ID.
It can publish a parent, report a gap or fail that one subscription.
It cannot attach readers, call other operations or disconnect the device.
Both IDs are private, typed and never reused within the connection.

Preserve [operation exposure](capabilities.md#where-declarations-come-from)
and [binding order](capabilities.md#resolving-an-operation). Duplicate
`BindingId` values for one capability and operation fail registration before
publication. The owner accepts one declaration per capability. Multiple
providers can contribute routes to that registration. Merging independent
declarations will require agreement on identity and
[resolved types and units](types.md#schema-and-identity).

Check current access and connection state on every request, including a
join to existing work. An older snapshot does not acquire newer permissions.
Never silently switch a running subscription to another binding.

## Scheduling and shutdown

The owner is non-cloneable. It shares an `Arc<Mutex<SessionState>>` with
sessions and watches. The state contains connection status, live routes
and the subscription registry. Keep the mock's time and observation cache
in a private driver state under the same lock so a sampling pass can reserve
all its inputs atomically. Sessions keep their catalog snapshots outside the
lock so borrowed discovery and reading metadata stay valid. A disconnected
watch needs only its metadata, retained history and terminal result. Close
removes live routes to release callbacks that may hold client handles.

1. **Reserve.** Under the state lock, check liveness and reserve the specific
   work. Match watches by immutable entry, binding and rate within this
   connection. Give each new subscription a fresh ID. For a mock sampling
   pass, reserve every due slot and capture its current observation cell in
   the same transaction. A concurrent write cannot change those claims.
2. **Execute.** Release the lock before running callbacks, doing I/O, decoding,
   validating large values or waiting for a worker. The mock runs callbacks
   directly. A callback may read another capability or attach a watch.
   Serializing every session call through a blocking worker would deadlock
   that case. Keep the mock's recursion guard and unwind cleanup for
   [interrupted sampling passes](subscriptions.md#concurrency-and-shutdown).
3. **Publish.** Recheck the subscription instance under the lock. Publish one
   validated parent or gap to [shared history](subscriptions.md#bounded-delivery).
   Ignore a result if the subscription ended. A late producer cannot feed a
   new subscription with the same binding and rate. Select fields after
   releasing the lock.

On last detach, remove the subscription from the set that accepts work.
Give each successful start one stop handle. Take it once on last detach,
terminal failure or shutdown. Run cleanup and destructors outside
the lock, including the last drop of a callback that owns another watch.
On a stream failure, close only that subscription. On disconnect, reject new
work, close all subscriptions and release the driver once in-flight device
access has ended. Readers drain earlier events and receive one terminal error.
They never delay release of the probe.

Make close idempotent. Mark the connection closed and take its live resources
under the lock. Finish cleanup outside it. Never wait inside a callback for
that same callback to return. While closed, a producer reports `disconnected`
even if its subscription has already gone. On a live connection a stale
producer reports `stream_closed`.

The owner reserves a pending subscription before calling the stream start
callback. Concurrent compatible requests reserve independent cursors and
wait outside the state lock. They all receive the same start result. A
recursive request for that pending stream on the starting thread returns
`source_failed`. Setup failure removes the reservation. Shutdown wakes
waiting readers immediately. The owner discards late frames and stops a
source that finishes starting after shutdown.

### Mutating calls

Keep the [failure model](failures.md#what-happened-to-the-request).
Enqueuing work does not establish dispatch. Immediately before dispatch,
the session rechecks access and the driver checks the connection. Dispatch
begins at the mock handler call or the first transfer that could affect the
target. A disconnect before dispatch yields `disconnected`. After dispatch,
a lost reply yields `outcome_unknown`. Preserve a confirmed acknowledgement
even if shutdown races its delivery. Never retry through another binding.

## Verification and scope

The [owner tests](../crates/verlet-core/src/owner/tests.rs) combine a memory
read provider and a telemetry provider on one counting fake device. They
check open, start, stop and close counts across two readers and a reopen.
They also exercise concurrent joins, failed setup, callbacks that reenter
the session and shutdown during setup.

The [handle lifetime tests](../crates/verlet-core/tests/ownership.rs) hold
a read in flight during shutdown, open different catalog snapshots and
check that disconnect releases a callback that captured a session. The
[binding](../crates/verlet-core/tests/bindings.rs) and
[subscription](../crates/verlet-core/tests/subscriptions.rs) tests cover
selection, history, gaps and stale producers through the public API.

Mock callbacks are synchronous. Either a test or a runtime worker drives
the clock. Cross-process ownership in `verletd`, multiple interfaces per target
and a public provider API remain future work.
