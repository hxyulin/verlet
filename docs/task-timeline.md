# Task timeline

A task trace shows when each async task waited and when it ran.
[Embassy hooks](../crates/verlet-embassy/README.md#task-profiling) capture
events in firmware. The host can save them to [MCAP](recording.md#task-traces)
and rebuild task lanes. The [executor test](../crates/verlet-embassy/tests/trace_recording.rs)
connects those APIs in one process. Live transfer and the
[shared timeline view](#shared-view) are still planned.

## Events

`verlet-trace` is a `no_std` crate that firmware and host share. A producer
reports `Event { time_us, executor, kind }` in observation order.

| Kind | Meaning |
| --- | --- |
| `PollStart` | The executor starts working through its ready queue. |
| `ExecutorIdle` | The executor finished that batch. |
| `Spawn(task)` | A new lifetime of the task ID begins. |
| `Ready(task)` | The task was queued. This can happen during its own poll. |
| `PollBegin(task)` | The executor starts polling the task. |
| `PollEnd(task)` | The poll returned. |
| `End(task)` | The task finished. Its last `PollEnd` can still follow. |
| `Lost(count)` | The producer dropped `count` events, on any executor. |

Task IDs are opaque 32-bit values and a later lifetime can reuse one.
`TaskInfo { task, name, period_us, deadline_us }` labels one lifetime. Times
are microseconds on the target's clock. No event says who woke a task.

## Reducer

Enable the `timeline` feature for `verlet_trace::timeline`. It needs `alloc`
and builds for `wasm32-unknown-unknown` and for firmware targets.

```rust
use verlet_trace::timeline::Reducer;

let mut reducer = Reducer::new();
reducer.info(info);      // a TaskInfo, at the point the target reported it
reducer.push(event);     // every Event, in observation order
let timeline = reducer.finish();
```

`Reducer` is `Clone`. A live view clones it and calls `finish` on the copy.

A `Timeline` holds:

- `lanes`: one `Lane` per lifetime of a task ID on one executor, in the
  order first seen. `generation` counts the lifetimes of that ID on that
  executor from zero.
- `executors`: each executor with its `Batch` spans, from `PollStart` to
  `ExecutorIdle`.
- `losses`: one `Loss { start_us, end_us, count }` per `Lost` event. It
  runs from the last event before the report to the report.
- `malformed`: the number of events that contradicted the known state.
- `start_us` and `end_us`: the times of the first and last event.

A lane holds `Wait` and `Poll` spans in the order they ended.

- A wait runs from `Ready` to `PollBegin`. Repeated `Ready` events keep the
  first time.
- A poll runs from `PollBegin` to `PollEnd`. This is elapsed time. An
  interrupt or a higher-priority executor that preempts the poll makes it
  longer. The events cannot tell the two apart.
- A `Ready` during the task's own poll starts the next wait immediately.
  That wait overlaps the running poll. This keeps the wake-to-poll latency
  and deadline checks consistent with the firmware profiler.

Each span has `complete`. An incomplete span has one observed end and stops
where a loss, a contradicting event or the end of the trace cut it. It is
drawn and excluded from statistics.

`Lane::stats` returns the count, total and maximum of complete polls and
waits, the longest response and the number of deadline misses. A response
is a complete wait plus the poll that follows. It counts as a miss when it
exceeds the lane's `deadline_us`. Each poll counts as one activation, so a
job that awaits in the middle produces several short responses.

### Rules for irregular input

The reducer never panics and never reorders events.

| Input | Result |
| --- | --- |
| `End` before the last `PollEnd` | The lane ends at `End`. The poll span ends at `PollEnd`, after the lane's `end_us`. |
| `End` after `PollEnd` | The lane ends at `End`. |
| `Spawn` of the same ID between `End` and that `PollEnd` | The `PollEnd` closes the old lane's poll. The new lane is unaffected. |
| `Spawn` during an open poll | The next lifetime starts. A late `End` and `PollEnd` before the next poll still belong to the previous lane. |
| Other `Spawn` while a lifetime is open | The old lane closes without `ended`. Counts as malformed unless a loss fell inside that lifetime. |
| First event of an ID is not `Spawn` | Late attach. The lane starts there with `spawned` unset. A `PollEnd` with no observed begin yields no span. |
| `Lost` | Every open span ends, incomplete, at the last event before the report. Lanes stay open with unknown state. The label stays. |
| Equal timestamps | Kept in input order. Spans can have zero length. |
| A time earlier than the previous event | Counts as malformed and is raised to the previous time. |
| A long stretch without events | Nothing special. Open spans extend across it. |
| `PollBegin` with no `Ready`, a second `PollBegin`, `PollEnd` with no poll, a second `PollStart` | Counts as malformed. An open span closes as incomplete. |
| `TaskInfo` with an open lifetime of that ID | Labels that lane, on whichever executor runs it. |
| `TaskInfo` with no open lifetime | Waits for the next lifetime of that ID. |

### Limits of the reducer

- A lane is keyed by executor and task ID. If a loss hides both the `End`
  and the next `Spawn` of an ID, two lifetimes merge into one lane.
- A poll is not split into run time and preempted time. The view can show
  the overlap with polls of other executors, but an interrupt handler
  leaves no event.
- Deadline misses use the per-poll response above. The reducer does not
  check `period_us`. It passes the value through for the view.
- The reducer keeps every span in memory. A recording's
  [event limit](recording.md#limits-and-failure-handling) bounds a file. A
  live view needs its own retention window.

## Shared view

This section is a proposal for `verlet-ui`, the RXUI crate that desktop and
browser both mount. It adds no dependency on a probe, a daemon or a file.

### Data flow

1. `Recording::trace` returns the records of a file. A live session will
   deliver the same `TraceRecord` values over a future transport.
2. `verlet_ui::tasks::Lanes::new(&Timeline)` builds the view model once per
   timeline: rows, a sorted span index per row, and statistics.
3. `tasks::view(&Lanes, Window, cursor)` returns an `Element`. The parent
   owns the window and the cursor, as it does for charts.

### Rows

- One group per executor, in ID order, with a header row that draws the
  executor's batches as a thin bar.
- One row per task, keyed by executor, task ID and name. All generations
  of a key share the row, so a task that restarts every cycle does not add
  rows. A lane with no label shows its ID in hex.
- Rows keep first-seen order. The header toggles a sort by total poll time.
- A filter field matches the name, as the track list does today.

### Drawing

Each row is one custom-drawn strip, 18 px high, drawn with `ShapeDraw::rect`
like the plot's gap washes.

- Poll: a filled rectangle in the row's `style::ink` color.
- Wait: a rectangle of the same color at 30% opacity and half height.
  Keep the poll visible below a wait that starts during that poll.
- Incomplete span: the same shape with a faded right edge.
- Lifetime: a 1 px baseline from `start_us` to `end_us`. A lane with
  `spawned` unset starts with a dashed stub. A lane with `ended` set ends
  with a tick.
- Loss: a hatched band across all rows of all executors, labelled with the
  count.
- Deadline miss: a warning-color marker at the end of the poll.

The view draws at most one rectangle per pixel column per row. Spans that
fall into one column merge into a single rectangle with the poll share as
its opacity. A row finds its visible spans by binary search on the start
time, so drawing costs O(visible columns) per row.

### Time axis and cursor

- The horizontal axis is target time in microseconds. The view reuses
  `plot::Window`, `chart::ticks` and `chart::span_label`.
- Pan, zoom and the cursor line follow the chart contract in
  [charts.md](charts.md). The cursor readout names the span under it: kind,
  start, duration and whether it is complete.
- Charts of streams on the `target` clock share the window when both use
  the same target epoch. The view offers this only when the trace
  declaration and the stream declare the same target. Otherwise the
  timeline has its own window.
- A recording maps the recorder position to target time through
  `Trace::seek`: the batch written at or before the position gives the
  newest event time. This matches `Tracks::window` for streams and assumes
  no fixed offset between host and target clocks.

### Statistics panel

Selecting a row shows `Lane::stats` summed over the row's generations:
poll count, total, mean and maximum, wait mean and maximum, longest
response, deadline misses and the number of incomplete spans. With a
measure range active, the panel restricts the sums to spans inside it and
adds utilization: poll time divided by the range.

A footer shows `Timeline::malformed` and the total lost count when either
is nonzero.

### Live mode

The live client keeps one `Reducer` and a bounded record buffer. On each
frame with new records it pushes them, clones the reducer, calls `finish`
and rebuilds `Lanes`. When the buffer exceeds its bound, the client drops
the oldest half and replays the rest into a new reducer. The replay starts
as a late attach, which the reducer handles.

### Out of scope for the first view

- Wake arrows. No event names the waker.
- Interrupt rows and run time without preemption.
- Editing task labels. They come from firmware.
