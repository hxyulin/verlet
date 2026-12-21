# Shared subscriptions

Rust clients in one process can share a subscription on a `MockTarget`.
The driver can keep sampling while **neither client polls**.

A capture requests the whole `motor.state` record at 100 Hz. A plot requests
its `speed` field at 100 Hz. The session opens one subscription, validates
each record once and retains it in one bounded buffer. The capture and plot
can read at different times. Closing either leaves the other running.

## Who owns what

| Owner | State | Lifetime |
| --- | --- | --- |
| Connection | Live catalog entries, clock and active subscriptions | Shared by handles opened on the same target instance |
| Subscription | Resolved parent binding, schedule, source sequence, bounded history and terminal state | First compatible watch through last detach or source termination |
| Watch | Selection, selected descriptor, first eligible source sequence and next unread position | One client, independent of the session handle that created it |

`Session::watch` and `Session::watch_selected` each return an independent
`Watch`. Dropping it detaches that reader. Clients consume `WatchEvent::Sample`
and `WatchEvent::Gap` without managing the underlying subscription.

### When to share

Resolve and validate every request **before** looking for an existing
subscription. Check the live Subscribe binding, selection and rate. A matching
subscription cannot grant read access, bypass a blocked binding or expose a
field excluded by the provider.

Within a connection, share only when the resolved source binding, parent
capability, schema revision, clock and schedule match. The mock matches
the immutable runtime entry, binding ID and rate. The binding fixes the
clock and acquisition method. Both `target.open()` and `session.clone()` reach the same
registry. Two targets named `bench` still have independent registries.

The selection stays on the watch. A watch on the separately declared
capability `motor.state.speed` uses its own subscription. A 50 Hz request
also opens a separate subscription. It does not retune the 100 Hz source.
Polled subscriptions can still reuse one cached parent observation when
both rates are due together. Defer rate conversion and explicit phase requests.

## Incoming streams

`MockHandlers::subscriptions` replaces the default subscribe route. Configure
one polling route backed by the sample callback, any number of streaming
routes, or both. Externally driven streams need no sample callback.
Operation-level exposure still applies. See the [two-binding tests](../crates/verlet-core/tests/bindings.rs).

`target.stream(&watch)?` returns a producer for that exact subscription.
Push a whole parent value, even when the watch selects a field. Validate once
before publishing. A new reader starts at the next incoming frame or gap
with its own sequence zero. A producer holds no reader slot. Dropping the
last watch closes the subscription. A stale producer returns `stream_closed`
and cannot feed a replacement.

- `push(time_us, value)` publishes one sample. A malformed parent ends that
  subscription with `invalid_result`.
- `gap(time_us, count, reason)` reports a positive number of lost frames at
  the first missing timestamp. The next sequence advances by `count`.
- `fail(reason)` ends this subscription with `source_failed`. A target
  disconnect ends all subscriptions.

Timestamps must be nondecreasing within a stream. They may be irregular.
The requested rate identifies the subscription. The core never infers
missing frames from time differences. Advancing the mock clock, overriding
a sample or calling `sample_due` has no effect on external frames.

## Scheduled mock streams

Use `MockHandlers::scheduled_stream` to generate frames from the shared
sample callback on a specific stream binding. The [demo](../crates/verlet-core/src/demo.rs)
uses this pattern for `motor.state`.

```rust
let telemetry: BindingId = "telemetry".parse()?;
let handlers = MockHandlers::default()
    .sample(|us| Ok(motor_state(us)))
    .subscriptions([
        Binding::poll("mock".parse()?, 100, ClockSource::Host),
        Binding::stream(telemetry.clone(), 1000, ClockSource::Target),
    ])
    .scheduled_stream(telemetry);
```

Each binding and rate gets one producer. It starts at the current mock time
and uses the same deadline formula as polls. Reads, polls and generated
frames due together reuse the cached parent observation. Manual pushes
to a scheduled stream are rejected. Dropping the last reader cancels the
producer.

The producer timestamps each frame at generation. The watch receives
ordinary stream events and `Watch::next_due_us()` remains `None`.
A late manual pass produces one frame at the current time and preserves the
original cadence. If the next timestamp would overflow, readers drain the
last frame and receive `time_overflow`.

## Driving the mock

For polls and scheduled streams, a manual driver calls two methods on
`MockTarget`. The watches only consume buffered events.

| Method | Behavior |
| --- | --- |
| `next_due_us(&self) -> Option<u64>` | Earliest unclaimed deadline across live subscriptions. An overdue deadline can be in the past. |
| `sample_due(&mut self)` | Run one acquisition pass at the current target time. Publish errors to the affected watches. Never sleep or advance time. |

This example opens two sessions. The plot receives both points even though
it starts polling after the second acquisition. The driver needs no worker
thread or async runtime.

```rust
use verlet_core::{
    CapabilityId, Descriptor, Error, Field, MockSignal, MockTarget, ScalarType,
    Selector, Unit, Value, WatchEvent,
};

fn main() -> Result<(), Error> {
    let mut target = MockTarget::new("bench".parse()?);
    let id: CapabilityId = "motor.state".parse()?;
    let speed = Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond);
    let state = Descriptor::record("MotorState", vec![Field::new("speed", speed)]);
    target.add_signal(MockSignal::structured(id.clone(), state, |us| {
        let speed = if us == 0 { 8.0 } else { 9.0 };
        Ok(Value::Record([("speed".into(), Value::F32(speed))].into()))
    }))?;

    let mut capture = target.open()?.watch(&id, 100)?;
    let field = [Selector::Field("speed".into())];
    let mut plot = target.open()?.watch_selected(&id, &field, 100)?;
    for _ in 0..2 {
        let due = target.next_due_us().unwrap();
        target.advance_us(due.saturating_sub(target.time_us()?))?;
        target.sample_due();
        assert!(matches!(capture.poll()?, Some(WatchEvent::Sample(_))));
    }
    for (time_us, speed) in [(0, 8.0), (10_000, 9.0)] {
        let Some(WatchEvent::Sample(point)) = plot.poll()? else {
            panic!("expected a speed sample");
        };
        assert_eq!((point.time_us, point.value), (time_us, Value::F32(speed)));
    }
    assert!(plot.poll()?.is_none());
    Ok(())
}
```

When migrating a loop that sampled on `poll`, call `sample_due` at startup
and after advancing to each desired acquisition time. Calling it twice at
the same time produces no duplicate. Advancing by a second in one jump
at 100 Hz simulates a **late driver**.
Stepping through every deadline without polling simulates a **slow reader**.
Neither case replays invented historical values.

Drive from the target's earliest deadline. If it has already passed, sample
at the current time. Drain ready events until `poll`
returns `Ok(None)`, an error arrives or the capture reaches its record limit.
Drain after the final pass even when there is no next deadline.
`Watch::next_due_us` continues to describe that watch's next unread position.
It can point into buffered history. In a shared session, keep blocking
stdout and rendering off the acquisition path.

## Joining a running schedule

For a mock or a manually driven probe, the first polled watch starts a
schedule at the current time. A [managed probe](runtime.md#probe-io) counts
from the connection's clock origin instead. Its first reader starts at the
current slot so the worker can sample immediately. The next deadline can
be less than one period away. Later deadlines line up across signals of
the same rate. No reader receives gaps for time before its first slot.

Number source slots from zero. The deadline for slot `n` is
`start_us + floor(n × 1_000_000 / rate_hz)`. Use wide intermediates and
checked time arithmetic. Derive each deadline from the original start to
avoid accumulating rounding error. If the next deadline cannot fit in
`u64`, finish the schedule after its last representable slot. Let readers
drain it. A fresh request can then start a new schedule.

A watch joining at the same rate adopts the existing schedule. Its first
eligible slot is the later of the first unclaimed slot and the first slot
whose deadline is at or after the join time. For elapsed time `t` in
microseconds, the latter is `ceil(t × rate_hz / 1_000_000)`. Reserve all due
slots for the pass before calling any generator.
Two watches opened at the schedule origin before the first pass both get
slot zero. A watch opened
after slot zero was claimed waits for slot one, even at the same timestamp.
This avoids replaying old data or shifting an existing schedule.

For a watch starting at source slot `base`, delivery sequence is
`source slot − base`. A gap consumes as many sequence numbers as its count.
Subtract the base only after clipping the range to the watch's lifetime.
Source slots are local to one subscription. Output stream IDs and saved
[capability IDs](capabilities.md#selecting-fields-of-a-structured-value)
have different lifetimes.

At elapsed time `t`, the latest due slot is
`floor(((t + 1) × rate_hz − 1) / 1_000_000)`. If more than one slot is due,
publish a single gap for all but the newest slot. Sample once for the newest
slot and record the actual source time.
For example, after sampling at 0 ms, a 100 Hz driver next runs at 55 ms.
It skips slots 1–4 and samples slot 5 at 55 ms. A watch that joined at
25 ms starts at slot 3. It receives a gap at local sequence 0 with count 2
and first missing deadline 30 ms, then sample 2 at 55 ms.

## Bounded delivery

Store immutable parent observations in source order. A sample occupies one
entry. A gap occupies one entry covering a half-open range of slots, even
after a large clock jump. The mock retains up to 64 entries per subscription.
Tests can use smaller capacities. The bound counts entries. Actual
memory also depends on the parent value size. Firmware has its own
[byte and queue limits](firmware.md#what-runs-on-a-tick).

On publication, evict the oldest entries as needed. Never wait for a cursor.
Initialize each cursor to its first eligible source slot. A cursor ahead of
the published history waits for new data, even if an earlier slot is in flight.
On each poll, return at most one event in this order.

1. If the cursor precedes the oldest retained slot, emit one
   `GapReason::BufferOverrun` (`buffer_overrun`) up to that slot. Advance
   the cursor to it. The original causes of evicted gaps are no longer known.
2. If a retained gap covers the cursor, deliver only its unread suffix.
   Advance to the end of that range. Incoming gaps carry the producer's
   timestamp. Polling gaps follow the timing rule below.
3. For a retained sample, select the requested field and advance one slot.
   An absent bounded-array element yields `element_absent` for that watch
   at the parent observation's actual timestamp.
4. When caught up, deliver any terminal error once. Otherwise return
   `Ok(None)`. A client may drop its watch without draining.

A stream reader keeps one shared timestamp marker for its next unread
record. The producer fills it on arrival. If that record is evicted, the
marker preserves its timestamp without keeping its value alive.

A polling gap starts at the first missing deadline or the last observation
this reader saw, whichever is later. The same rule applies after eviction.
For example, a 1 kHz poll for slot 0 may finish at 2,550 µs. If slot 1 is
skipped, the reader sees the sample and the gap at 2,550 µs, in sequence
order. The slot 1 deadline remains 1,000 µs. Call `Watch::next_due_us()`
before consuming the gap to inspect that deadline. The next sample still
reports its actual completion time.

The overrun code distinguishes local history loss from a late acquisition
pass (`late_poll`) and a missed observation at the source (`sample_gap`).
Keep the [existing gap fields](failures.md#reads-and-watches). Each source
slot contributes at most once to each watch's output.

### Worked example

In this test the mock retains three entries. The capture polls every tick. The plot
joins at 5 ms, reads its first point at 10 ms and then pauses until after
the pass at 50 ms.

| Time | Source slot | Capture receives | Plot receives while running |
| --- | --- | --- | --- |
| 0 ms | 0 | Sample 0 | Not attached |
| 10 ms | 1 | Sample 1 | Sample 0 |
| 20 ms | 2 | Sample 2 | Paused |
| 30 ms | 3 | Source gap 3 | Paused |
| 40 ms | 4 | Sample 4 | Paused |
| 50 ms | 5 | Sample 5 | Paused |

The buffer now holds slots 3, 4 and 5. The plot needs slot 2. Four polls
deliver an overrun at local sequence 1, the source gap at 2, then samples
3 and 4 with their original timestamps. The capture reports no overrun.
If the plot waits one more tick, slot 3 is gone too. It receives a single
overrun covering local sequences 1 and 2, then samples 3, 4 and 5.

## Concurrency and shutdown

- Serialize attach, claim, detach and publication against the registry.
  A pass reserves due ranges and captures the mock snapshots under the
  clock's synchronization. Release locks before running generators,
  projecting fields, copying large values or doing I/O. A poll can take a
  shared reference to an immutable entry and release the lock immediately.
- Track attached watches explicitly. Temporary references held by a driver
  are not readers. On last detach remove the subscription and stop it once.
  If a generator finishes after removal, discard its result. Compare the
  subscription instance on publication so an old result cannot reach a
  replacement that reused the same key.
- Reads still check their own binding. They can reuse a current mock
  observation without consuming a watch slot. A mutation can invalidate
  that cache. It never rewrites history, advances a cursor or resamples a
  slot already claimed.
- A new subscription at the same target time can reuse a cached observation,
  including a source failure. Advance the mock clock to request a fresh sample.
- Keep generator dependencies acyclic. Recursive sampling on one thread
  returns `source_failed` even if a write cleared the cache. A cycle across
  threads can deadlock.
- Generator panics propagate to the driver. If the stack unwinds, unfinished
  slots in that pass become source gaps. Readers that kept up with the driver
  can distinguish an interrupted pass from a buffer overrun.
- A malformed parent or terminal source failure closes the affected
  subscription. Closed subscriptions stay in the registry only for their
  existing readers. A new request starts a fresh subscription even while
  earlier readers drain. Disconnect closes every active subscription on
  that target and prevents new requests.
  Stop accepting new data immediately. Keep the terminal error outside the
  ring so it cannot be evicted. Each reader drains earlier events, receives
  the error once, then has no next deadline. A caught-up reader observes
  disconnect on its next poll even if no slot is due.
- Dropping a session handle leaves its watches alive. Dropping the mock
  driver closes its connection so surviving readers cannot wait forever.
  Reconnection requires fresh discovery and new watches.

## Regression checks

- Count source starts and stops separately from generator calls. Exercise
  both close orders, invalid requests, two identical target IDs, different
  rates and a new subscriber joining during a callback.
- Reproduce both timelines above. Also evict the source gap before the
  plot resumes. Verify contiguous coverage without double counting.
- Run through fractional deadlines at 3 Hz and the last representable target
  time. A large time jump must take bounded work per subscription.
- Stall both clients, mutate the target between passes and verify retained
  records stay immutable. Check that a missing array element affects only
  its own selection.
- Drop the final reader during a generator call and reopen the same key.
  Verify one stop and no stale publication. Disconnect with a full buffer
  and verify terminal delivery to both clients.
