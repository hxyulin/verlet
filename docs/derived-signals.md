# Derived signals and transforms

The desktop uses the [typed evaluator](../crates/verlet-ui/src/derived.rs)
for [trace transforms](desktop.md#transform-a-trace) in live and replay charts.
Save formulas in [workspaces](workspaces.md#version-2).
The [analysis example](examples/analysis.verlet.toml) works with the
demo and recordings of its inputs.

A derived signal is a named series computed from other signals in one tab.
A transform is a shortcut for creating one. A trace places a signal on a
chart. Copying a trace reuses its computation. Changing a trace's color,
label, axis or visibility affects only that placement.

## Evaluate a snapshot in Rust

Use `verlet_desktop::derived::Program` without opening a window. Pass the
descriptor of each selected field and the definitions keyed by workspace
name. Compile once, then evaluate on successive raw snapshots.

```rust
use verlet_desktop::derived::Program;

let program = Program::compile(
    &[("speed", speed_watch.descriptor())],
    &[
        ("smooth", "moving_mean(speed, 100ms)"),
        ("ripple", "speed - smooth"),
    ],
)?;
let results = program.evaluate("speed", &history, first..end, &["ripple"])?;
let residual = &results["ripple"];
```

`history` holds raw `WatchEvent` values from one binding in acquisition
order. Start a fresh history after a rebind or schema change. The half-open
index range selects output positions. Include preceding events for warm-up.
The evaluator keeps the visible interval and uses as much earlier history
as fits within 10,000 observations. Use `0..history.len()` for a complete
bounded snapshot. The evaluator neither fetches missing history nor holds
state between calls.

`program.output(key)` gives the driver, direct references, result kind, unit and maximum
combined window duration. Delta and derivative also need a previous observation.
Only requested definitions and their dependencies run. Aliases share a
result buffer. Each observation preserves sequence and time and contains
a number or a typed break reason.

Run the [evaluator tests](../crates/verlet-desktop/tests/derived.rs) and
the [recording comparison](../crates/verlet-desktop/src/tests.rs) with

```sh
cargo test -p verlet-desktop --test derived
cargo test -p verlet-desktop --lib derived_motor
```

## Tuning workflow

1. Click the speed trace and choose **Transform → Mean · 100 ms**.
   Preview the original and filtered curves together. Choose
   **Add trace** to overlay the result as `smooth`. Keep speed visible.
2. Choose **+ Chart → Formula**. Select `speed`, type `-`, select `smooth`
   and name the result `ripple`. Check the inferred unit, clock and preview.
   Choose **Add chart** to plot the residual on its own scale.
3. Measure peak-to-peak ripple, pin RMS and open **Frequency & spectrum** on the residual.
   Use the same A–B interval to compare the original and filtered signals.
4. Save the workspace. Record the raw inputs and reopen the layout on the
   recording. The same formula runs on the recorded samples.

**Transform**, **+ Trace → Formula** and **+ Chart → Formula** open the
same [editor](desktop.md#write-and-edit-a-formula). The picker lists
unused formulas too. **Edit formula** shows affected charts and dependent
formulas. Choose **Duplicate** to try a variant without changing them.
Removing a trace keeps the definition. **Delete** becomes available once
no chart or formula refers to the definition.

## Supported expressions

Both operands of `speed - smooth` descend from `speed`. They refer to the
same observations even when timestamps repeat. For independent watches,
[choose a driver](multi-input-formulas.md#start-with-tracking-error)
and match the other inputs at its timestamps. The editor and the
[Rust API](multi-input-formulas.md#evaluate-a-batch-in-rust) share the
same evaluator.

| Expression | Meaning |
| --- | --- |
| `speed * 0.5`, `offset(speed, -2)` | Scale by a dimensionless constant or add a bias in the input unit. |
| `abs(speed)`, `-speed` | Magnitude or inversion, preserving the unit. |
| `convert(speed, "rpm")` | Convert rad/s to revolutions per minute using 60 / (2π). |
| `delta(counter)` | Subtract the previous observation before any float conversion. |
| `derivative(speed)` | Divide the successive difference by elapsed source seconds. |
| `rms(current, 250ms)` | Square root of the trailing sample mean of squares in the input unit. |
| `moving_mean(speed, 100ms)` | Arithmetic sample mean over the trailing interval. |
| `speed - smooth` | Difference in the common unit, preserving the input timeline. |

The parser accepts references, finite numeric literals, durations,
parentheses, unary minus, `+`, `-`, `*`, `/` and named functions.
Use conventional arithmetic precedence. Accept positive durations in
`us`, `ms` or `s` that resolve to whole microseconds. Reject constant-only
outputs. Limit multiplication and division to scaling by a constant in
this version. A zero divisor fails validation.

Resolve references against workspace keys. Use bare identifiers such as
`speed` or `ref("left wheel")` for other keys. The picker inserts the
reference and displays the source path. Never parse the legend label.
Allocate a stable key when a signal is first referenced, even before the
first save. Raw and derived keys share one namespace.

### Values and units

Keep the [raw descriptor and value](types.md) intact. Use checked signed
128-bit arithmetic for integer differences, sums and products. Floating
operations use host `f64`. Require `float(x)` where a conversion could
silently round a large integer. For a counter above 2⁵³, prefer
`float(delta(counter))` to `delta(float(counter))`. Leave booleans out
of arithmetic until an explicit mapping is available. Compute integer
window sums exactly, then divide once for the floating mean. Require
explicit conversion for a mean or RMS of wide integers that could lose precision.
RMS checks each square and the sum for overflow.

A derivative subtracts integer readings before converting the difference
to floating point. This preserves a one-count change near `u64::MAX`.
The unit rad/s becomes rad/s². Append `/s` to any other known unit.
An unknown unit stays unknown.

Addition and subtraction require identical units. Preserve an unknown
unit through single-input operations and allow differences within that
same lineage. Two unknown units from unrelated inputs do not establish
compatibility. Treat custom units as opaque. Start with explicit conversion
pairs such as rad/s ↔ rpm and A ↔ mA. Axis labels and cursor values use
the result unit. Changing a label never changes a value.

## Time and gaps

Emit one result position for each driver observation. Keep its source
timestamp and sequence. Propagate a driver gap once with its original count,
even when several branches depend on it. Evaluate in sequence order.
Use the raw timeline before pixel reduction or cursor clipping.

Both `moving_mean` and `rms` use trailing windows. Each window contains
samples in `(t − width, t]` up to and including the current observation. Require uninterrupted history back to the left
boundary. Weight samples equally. A value exactly on the left boundary
establishes coverage and contributes no weight. For example, at 30 ms the
mean below uses 2, 4 and 6.

| Time (ms) | Input | Mean over 30 ms | Input − mean |
| ---: | ---: | ---: | ---: |
| 0 | 0 | Warming up | Warming up |
| 10 | 2 | Warming up | Warming up |
| 20 | 4 | Warming up | Warming up |
| 30 | 6 | 4 | 2 |
| 40 | Gap | Gap | Gap |
| 50 | 8 | Warming up | Warming up |
| 60 | 10 | Warming up | Warming up |
| 70 | 12 | Warming up | Warming up |
| 80 | 14 | 12 | 2 |

Treat warm-up, calculation errors and missing source observations as
distinct reasons for a break in the plotted line. Only source loss counts
as dropped samples. Overflow and non-finite values invalidate the affected
output. Reset dependent window state on invalid input, a gap, a sequence
break, a backwards clock, a schema change or a new binding. An irregular
time interval alone does not prove a dropped sample.

Compute the required history along each dependency path. Nested windows
add their durations. Delta and derivative need the preceding sample.
A zero or negative source interval breaks the derivative with
**Source time did not advance**. The current reading starts the next interval.
Matching independent inputs requires ordered histories. A backwards clock
invalidates the join.

On a replay seek, fetch the required history before the visible range.
Evaluate forward and crop the result. In live and frozen views use all retained history available before
the range. When retention cuts a window short, show **Warming up**.
Zooming and moving A–B only change which outputs are inspected. With the
same history, timestamps, gap reasons and integer results must agree across
live, freeze and replay. Compare floating results within numerical tolerance.

## Shared chart model

The evaluator runs independently of RXUI. It reads bounded snapshots
and has no session handle. This adds no firmware
work, probe reads, protocol fields or MCAP channel types.

The [chart layout](../crates/verlet-desktop/src/charts.rs) distinguishes
raw, derived and unresolved signals. Only a raw ID indexes a watch or
recording track. Each layout shares one immutable calculation plan.
The layout and definitions change in one undo step. Rejected edits leave
the previous graph and traces intact. Undo holds no readers or samples.

The [worker](../crates/verlet-desktop/src/charts/calculations.rs) evaluates
each requested definition once per snapshot. Multiple placements share
the output buffer. A tab permits one batch in flight and takes the latest
available inputs for the next batch. Pausing, seeking or replacing a source
invalidates pending results. Live plots show the corresponding raw snapshot
alongside the calculated result. The watch table continues to update.

The [scalar history view](../crates/verlet-desktop/src/history.rs) reads
both buffer formats for plotting, cursors, statistics and
[frequency analysis](charts.md#find-oscillations). It keeps integer
differences exact and preserves floating results at double precision.
A warming window leaves a break in the curve and does not contribute to
the dropped observation count.

Each tab allows 32 definitions. Each expression allows 256 syntax nodes
and depth 32 including dependencies. Each evaluation uses at most 10,000
observations per input, including warm-up. The combined window duration
along any input path cannot exceed ten seconds.

## Workspace and recording integration

Raw layouts use workspace version 1. Version 2 stores formulas with
an inferred timeline. [Version 3](workspaces.md#version-3) adds a driver
and optional matching policies for mixed timelines. The desktop infers
the result type and unit. Traces and measurement pins share each definition
by key.

```toml
[derived.smooth]
expression = "moving_mean(speed, 100ms)"

[derived.ripple]
expression = "speed - smooth"
```

The workspace includes raw requests even if no chart plots them.
Missing bindings leave dependent traces in place. **Rebind** repairs
them together. The reader rejects invalid formulas before starting
any watches. Older readers reject an unknown function even in an unused
definition. The editor uses existing history for previews.

Review the raw watches before applying a workspace. Stopping or removing
a watch first lists the formulas it feeds. Recording warns about missing
or stopped inputs and lets you continue with the running watches.
The [MCAP file](recording.md) contains raw observations. Keep the
workspace alongside it to reproduce the calculations.

## Next passes

Defer interpolation, cross-run alignment and general scripting. A workspace
can describe calculations without executing arbitrary code.

## First acceptance checks

- Overlay `smooth` twice and plot `ripple`. Count one evaluation per
  definition per snapshot and no extra acquisition. Hide the raw trace.
- Reproduce the table above after a backward seek and a zoom. Inspect
  the residual with A–B and verify a spectrum spanning the gap is refused.
- Check a one-count delta near `u64::MAX`, a repeated timestamp and an
  input whose first visible sample needs earlier history.
- Try a cycle, invalid conversion and incompatible axis edit. Verify the
  previous formula still runs. Save, reopen with a missing input and rebind.
