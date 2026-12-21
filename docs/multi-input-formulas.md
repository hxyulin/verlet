# Multi-input formulas

The [Rust evaluator](../crates/verlet-desktop/src/derived.rs) and desktop
chart model support multi-input formulas in live, frozen and replay views.
The editor and workspace versions 1 and 2 still limit formula authoring to
[single timelines](derived-signals.md). The workflow and version 3 file
format below describe the next integration.
Alignment runs on the host and needs no extra probe reads or MCAP fields.

## Evaluate a batch in Rust

Use `Program::compile_aligned` with a descriptor and `Domain` for each
raw key. Pass `Formula::new("error", "command - measured").on("measured", &policies)`
to choose the measurement timeline. Omit the overrides with `&[]` for
exact matches. The [Rust example](../crates/verlet-desktop/src/derived.rs)
uses a 15 ms hold limit. A named output exposes its driver, direct
references and full set of raw inputs separately.

Call `Program::evaluate_batch` with a snapshot for every required input.
All snapshots must belong to the declared domains. Supply one contiguous
history per key, including warm-up. Set `visible` to the desired output
range on each driver. The same history can serve as a secondary for
another result in this batch. The evaluator uses its full retained slice
when matching, regardless of the visible range.

- Set `before_us` to the timestamp immediately before a cropped slice.
  Set `End::Next(t)` when the first event beyond its right edge is at
  time `t`. Both neighbors matter when timestamps repeat.
- Use `End::Live` while a stream can still advance. Use `End::Frozen`
  for a snapshot that cannot resolve its tail. Reserve `Drained`,
  `Stopped` and `Failed` for actual ends.
- Read `observations` and `break_before` together. The `pending` count
  describes the remaining visible positions. Each shared match map
  covers the full visible range. A sample index addresses the secondary
  snapshot, including its warm-up prefix. The corresponding age is in
  microseconds. An aligned transform can still fail on a matched sample.

Run the [alignment tests](../crates/verlet-desktop/tests/alignment.rs) and
the [desktop tests](../crates/verlet-desktop/src/tests/aligned.rs) with

```sh
cargo test -p verlet-desktop --test alignment
cargo test -p verlet-desktop --bin verlet-desktop tests::aligned
```

## Start with tracking error

A controller reports measured speed at 1 kHz and sends a command at
100 Hz. Plot `command - measured` in rad/s at **measurement times**.
Changing the expression to `measured - command` should change the sign
and keep the same timestamps.

1. Choose **+ Chart → Formula** and enter the expression. When a second
   timeline appears, show **Sample at**. Select `measured`. Starting from
   a trace can preselect its timeline. A blank editor requires a choice.
2. Start with **Exact**. Preview how many measurement positions have a
   unique command at the same source time. If the clocks have a phase
   offset, there may be no matches at all.
3. If the controller keeps its last command, choose **Previous** for
   `command` and enter a maximum age, for example 15 ms. Show how many
   positions use a held value, the oldest age, misses and pending positions.
   Never enable hold automatically.
4. Apply the formula as `error`. At a cursor show the measurement time,
   the command value and source time, and the actual age. For example,
   a measurement of 94 at 37 ms and a command of 100 at 30 ms give
   an error of 6 rad/s with a 7 ms old command.

Choosing command times instead asks a different question. It gives one
error per command and can hide the transient between commands. Use the
same editor and preview for live data, frozen views and recordings.

## One driver per result

The driver is a raw workspace key. Its observations define the output
positions, sequence numbers, timestamps and gaps. Do not create a regular
grid, pick the fastest input or infer a driver from operand order.

- Require one session and clock domain, or one capture and clock domain.
  Check every transitive input, including hidden and unresolved requests.
  Reject host/target mixes, separate runs and known clock resets. A
  binding change starts a fresh history for the affected calculations.
- Within a driver, pair branches by observation position. Two samples
  at the same time remain distinct. `speed - smooth` keeps its current
  behavior, including when both depend on a repeated timestamp.
- Across raw keys, match [source timestamps](recording.md#file-contract).
  Each [watch has its own sequence origin](subscriptions.md). Neither
  sequence equality, equal rates nor a shared binding identifies the same
  frame across watches. Apply the same rule to different fields projected
  from one MCAP channel so replay does not silently gain a different
  matching policy. Exact time alone cannot prove hardware coherence.
- Keep the existing typed arithmetic. Addition and subtraction across
  inputs require equal known units. Convert explicitly before combining.
  Two unrelated unknown units cannot match. Preserve integer precision,
  explicit float conversions and the existing limits on products and ratios.

## Decide a match

For each driver sample at time `t`, look at each other required timeline
in source order. Group equal timestamps. Include gaps and invalid positions
when deciding which group is latest. Only values at or before `t` qualify.

| Policy | Rule once the input has advanced past `t` or ended |
| --- | --- |
| Exact | Require one valid observation at `t`. Otherwise report why it is unavailable. |
| Previous | Select the latest group with time `s ≤ t`. Require one valid observation and `t − s ≤ max_age_us`. Age zero is an exact match. |

Check the time ordering before subtracting unsigned timestamps. A gap
blocks use of all earlier values from its first missing time until a new
valid sample. Its count describes lost observations, not elapsed time.
Until the next sample, report that gap under either policy. Multiple
samples in a candidate group are ambiguous, even if their values agree.
A newer invalid, warming or ambiguous group blocks fallback to an older
good value. Never interpolate or use the nearest future sample.

For this example the age limit is **10 ms**. The command stream also
has a sample at 70 ms, so all listed times are decided.

| Driver time (ms) | Measured | Command event | Exact error | Previous error |
| ---: | ---: | --- | ---: | ---: |
| 0 | 8 | 10 | 2 | 2 |
| 5 | 9 | — | No match | 1 |
| 10 | 11 | 12 | 1 | 1 |
| 20 | 10 | — | No match | 2 |
| 21 | 10 | — | No match | Stale |
| 25 | 10 | Gap | Gap | Gap |
| 30 | 11 | — | Gap | Gap |
| 35 | 12 | 15 and 16 | Ambiguous | Ambiguous |
| 40 | 13 | — | No match | Ambiguous |
| 45 | 16 | 20 | 4 | 4 |

A driver gap passes through once with its original count. A secondary
gap can invalidate many driver samples. Record its input key and reason
on affected positions, and count the original loss once on that input.
Keep no match, stale, ambiguous, incomplete history, warm-up and arithmetic
errors separate from dropped observations. Break the line at unavailable
positions. Reset dependent windows and deltas across a discontinuity,
including a secondary gap between two otherwise valid driver matches.
In that case keep the new point and mark the break before it.

## Live delivery and replay

A live input can deliver another observation at its latest timestamp.
For either policy, wait for a timestamp **strictly greater** than `t`
on every independent required input, or a drained end of stream.
A later event proves completeness without contributing its value.
The driver needs no lookahead on itself.

For example, under Previous a command at 30 ms cannot yet settle a
measurement at 37 ms. A delayed command at 36 ms changes the candidate.
A second at 36 ms makes it ambiguous. A command at 40 ms closes the
decision in either case. Even an exact match at 37 ms must wait for
the next distinct timestamp to rule out duplicates.

- Publish the decided prefix per result. Show the pending tail as
  **Waiting for command**, with the last settled time. Exclude it from
  statistics and analysis. Other charts and independent formulas keep
  updating. Do not stall acquisition or use a wall-clock timeout as
  evidence of a missing source event.
- This can add one slow input period plus delivery delay. A silent
  event-driven input can leave the tail pending indefinitely. The age
  bound limits reuse of a value. It cannot prove delivery is complete.
  Keep only pending positions within the existing driver history. Report
  evicted pending positions as incomplete, without inventing source loss.
- A drained end seals the last timestamp. Allow matches through that
  timestamp. Treat later positions as unavailable for that input, even
  under Previous. A user stop or failure must not manufacture fresh
  commands. Preserve the reason. A restart invalidates earlier joins.
- Freeze captures the published input snapshots and their progress
  together. It does not seal a live stream. Mark the undecided suffix
  incomplete in that snapshot. Resume can resolve it from retained data.
- Replay uses the completed file. Host receipt time moves the playhead.
  Inspect source-time neighbors on either side of the requested range,
  including duplicate groups at both edges. A cropped window never
  proves completion. A later receipt can settle an earlier source time.
  Replay reconstructs the final signal, not the order of UI updates.

For identical source histories, settled live values and diagnostics must
match replay. The [recorder](recording.md#capture) has independent readers.
Different start positions, overruns or missing channels can legitimately
change the available history.

Each live reader has a fresh identity. Its snapshot carries the retained
events, end state, observation count and timestamp immediately before the
retained prefix. If that predecessor equals the first retained time,
the first timestamp group is incomplete. Replay checks the adjacent index
entries for the same evidence. A group at the upper edge also needs a
strictly later timestamp or a known end.

The chart worker reads each required raw key once per batch, including
hidden inputs. It publishes the raw snapshots and derived results together.
An edit, seek or reader replacement invalidates work in flight. A terminal
state change schedules evaluation even if the event buffer is unchanged.
Plots, measurements and spectrum analysis honor breaks between valid
points when a secondary input lost observations.

## Where transforms run

Evaluate each single-timeline subtree on its own observations before
aligning its result. Evaluate mixed subtrees on the chosen driver. This
keeps extracting a subexpression into a named formula predictable.

- `moving_mean(command, 100ms) - measured` averages command samples once
  each, then matches that mean to measurement times.
- `moving_mean(command - measured, 100ms)` averages error samples at
  measurement times. A held command can contribute to several errors.
- `delta(command) - delta(measured)` computes each difference on its own
  timeline. `delta(command - measured)` differences consecutive errors.

A named mixed result keeps its driver and its own match decisions.
`abs(error)` and `error - moving_mean(error, 100ms)` inherit measurement
positions. Initially require all referenced mixed results to use the
same driver as the new result. Reject re-aligning a mixed result onto
another driver. This avoids holding an already held value for a second
age budget. Preserve original input ages through downstream transforms.

For each output, retain the contributing input positions alongside the
typed values. A cursor can look up their source timestamps and ages in
the same snapshot. Share these position maps across placements. Keep
diagnostic text out of the per-sample buffers.

## Proposed workspace version 3

Keep version 1 for raw layouts and version 2 for single-timeline formulas.
Use version 3 when any definition combines timelines, including unused
definitions. Older readers should reject the file before binding. The
following fragment assumes compatible raw requests named `measured` and
`command`.

```toml
version = 3

[derived.error]
expression = "command - measured"
driver = "measured"

[derived.error.align.command]
mode = "previous"
max_age_us = 15000

[derived.filtered_error]
expression = "moving_mean(error, 100ms)"
```

Require `driver` when a definition combines distinct operand timelines.
It must name one of those raw timelines. A single timeline is implicit.
Omitted alignment entries mean Exact. Store overrides by the raw key
of the secondary timeline, including when a named single-input result
supplies its values. All branches from that timeline share the policy
within this definition. A downstream reference to `error` inherits its
decisions without repeating its settings.

Reject unknown or unused keys, overrides for the driver, unsupported
modes, ages on Exact, and missing, zero or excessive ages on Previous.
Validate the entire graph before opening readers. Persist all raw
dependencies. If one is missing, keep its placements, list the affected
results and rebind the raw key once. Do not substitute a different driver
or silently drop an override during edits.

## Implementation order and checks

1. **Typed evaluator.** The [compiler](../crates/verlet-desktop/src/derived/compile.rs)
   inserts alignment at the first operation combining timelines.
   The [matcher](../crates/verlet-desktop/src/derived/alignment.rs) walks
   both histories in source order and shares one position map per driver,
   secondary and policy. The single-input API remains available.
2. **Snapshots and charts.** The [reader](../crates/verlet-desktop/src/reader.rs)
   and [worker](../crates/verlet-desktop/src/charts/calculations.rs) track
   all dependencies. Tests compare delayed live delivery, freeze, stop,
   restart, failure and backward MCAP seeks.
3. **Editor and persistence.** Use the same alignment plan for preview,
   plots, cursor details, pins and analysis. Round-trip the example,
   including hidden inputs. Verify that
   a failed edit leaves the working graph intact and that existing v1 and
   v2 layouts retain their behavior.

Keep the [current bounds](derived-signals.md#shared-chart-model).
Charge trailing windows and maximum hold ages along each dependency path
against ten seconds. Include warm-up and preceding delta samples in the
10,000 observations per raw input. Use boundary timestamps to prove group
completeness without reading an unbounded run of duplicates. When history
is insufficient to establish a match, report incomplete history. Never
guess that the first retained value is unique.
