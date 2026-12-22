# Task timeline

A task trace shows when each async task waited and when it ran.
[Embassy hooks](../crates/verlet-embassy/README.md#task-profiling) capture
events in firmware. The host can save them to [MCAP](recording.md#task-traces)
and rebuild task lanes. The [executor test](../crates/verlet-embassy/tests/trace_recording.rs)
connects those APIs in one process. The [shared timeline view](#shared-view)
draws the lanes in the desktop and in the browser.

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

`verlet_ui::tasks` is the RXUI timeline that the [desktop](desktop.md#inspect-tasks)
and the [browser](web.md#inspect-tasks) both mount. It depends on no probe,
daemon or file.

### Data flow

1. `Recording::trace` returns the records of a file. A live daemon session
   delivers the same `TraceRecord` values in batches from
   `verlet_daemon::Trace::read`.
2. `tasks::Lanes::new(&Timeline)` builds the view model once per timeline:
   rows, a span index per row and statistics. `Lanes::of(&Trace)` reduces
   a recorded trace first.
3. `tasks::Panel` holds the lanes, the time window, the cursor, the
   selected row and the measure range. `Panel::open` shows a finished
   trace. `Panel::feed` replaces the lanes of a live one and keeps the
   selection.
4. `Panel::view(cx, get)` returns an `Element`. `get` is a function from
   the host's root view to its panel, so the panel's listeners work in any
   host. `Panel::view_at` also takes the playhead of the frame, for a host
   that computes its position while it draws.

### Rows

- One group per executor, in ID order. Its header row draws the executor's
  batches as a thin bar and shows the number of tasks.
- One row per task, keyed by executor, task ID and name. All generations
  of a key share the row, so a task that restarts every cycle does not add
  rows. A lane with no label shows its ID in hex.
- Rows keep first-seen order. **By poll time** sorts each group by total
  poll time.
- The filter field matches the label, without case.
- Each row shows its share of the trace spent in polls.
- The view draws the first 256 matching rows and says how many it left out.

### Drawing

Each row is one custom-drawn strip, 18 px high.

- Poll: a filled rectangle in the row's `style::ink` color.
- Wait: a rectangle of the same color at 30% opacity in the lower third.
  A poll stays visible below a wait that starts during that poll.
- Incomplete span: the same shape, fading out over its last 12 px.
- Lifetime: a 1 px baseline from `start_us` to `end_us`. A lane with
  `spawned` unset starts with a dashed stub. A lane with `ended` set ends
  with a tick.
- Loss: a hatched band across all rows of all executors. The time axis
  labels it with the count.
- Deadline miss: a 3 px warning-color marker at the end of the poll.

The view draws at most one rectangle per pixel column per row. Spans that
fall into one column merge into a single rectangle with the covered share
as its opacity, never below 30%. A row finds its visible spans by binary
search, so drawing costs O(visible columns) per row.

### Time axis and cursor

The horizontal axis is target time in microseconds.

| Input | Action |
| --- | --- |
| Scroll | Zoom about the pointer, down to 20 µs. |
| Shift-scroll or horizontal scroll | Pan. |
| Drag | Pan. |
| Shift-drag | Place a measure range. |
| **Measure** | Place a range over the middle half of the window, or clear it. |
| Left and right arrows | Pan by a tenth of the window. |
| `+` and `-` | Zoom about the center. |
| Home or **Fit** | Show the whole trace. |
| Escape | Clear the measure range. |
| Click a row | Select it for the statistics. |

The readout names the span under the pointer: task, kind, start, duration
and whether it is incomplete. Inside a loss it adds the lost count.

A recording maps the recorder position to target time through
`tasks::playhead`: the newest event of the batches written at or before
the position. The timeline draws that time as the playhead. It assumes no
fixed offset between host and target clocks. The timeline keeps its own
window. It does not yet share one with charts on the `target` clock.

### Statistics

Selecting a row shows `Lane::stats` summed over the row's generations:
poll count, total, mean and maximum, wait mean and maximum, longest
response, deadline misses for a row with a deadline, and the number of
incomplete spans. With a measure range, the sums cover the spans that lie
inside it, and the panel adds utilization: poll time divided by the range.

The footer shows `Timeline::malformed` and the total lost count when either
is nonzero.

### Live mode

`tasks::Live` keeps a bounded record buffer. `Live::timeline` reduces the
buffer for the next `Panel::feed`. At the limit, the buffer drops its
oldest half and keeps the labels of tasks that are still open. The rest
then reduces as a late attach. `Live::dropped` counts the records that
left.

With **Live** on, the window follows the newest event and keeps its span,
one second at first. Zoom changes the span. Pan or **Fit** turn it off.

The desktop reads a daemon session on a worker thread, with a limit of
200,000 records. See [Inspect tasks](desktop.md#inspect-tasks).

### Checks

```sh
cargo test -p verlet-ui tasks
cargo test -p verlet-ui native_controls_pan -- --ignored
```

The second command renders the timeline off screen and drives pan, zoom,
selection and measurement through RXUI input. It needs a GPU and system
fonts. Set `VERLET_UI_DUMP` to a path to keep the frame as raw RGBA.

[tasks.mcap](../crates/verlet-web/fixtures/tasks.mcap) holds one second of four tasks on two
executors, with deadline misses, a restarting task, a task with no label
and one loss of 27 events. [tasks-and-watches.mcap](../crates/verlet-web/fixtures/tasks-and-watches.mcap)
adds a 50 Hz watch of one signal.

### Not implemented

- A window shared with charts on the `target` clock.
- Wake arrows. No event names the waker.
- Interrupt rows and run time without preemption.
- Editing task labels. They come from firmware.
- The browser's Canvas 2D fallback. The timeline needs WebGPU.
