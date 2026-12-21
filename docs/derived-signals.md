# Derived signals and transforms

The desktop package implements the [typed evaluator](../crates/verlet-desktop/src/derived.rs)
as a Rust library. The chart editor and workspace integration below are
planned. The app still opens [version 1 workspaces](workspaces.md). The
[version 2 example](examples/analysis.verlet.toml) supplies formulas for
the live and replay test.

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

`program.output(key)` gives the driver, result kind, unit and maximum
combined window duration. A delta also needs a previous observation.
Only requested definitions and their dependencies run. Aliases share a
result buffer. Each observation preserves sequence and time and contains
a number or a typed break reason.

Run the [evaluator tests](../crates/verlet-desktop/tests/derived.rs) and
the [recording comparison](../crates/verlet-desktop/src/tests.rs) with

```sh
cargo test -p verlet-desktop --test derived
cargo test -p verlet-desktop --bin verlet-desktop derived_motor
```

## Planned tuning workflow

1. Click the speed trace, choose **Transform → Moving mean** and enter
   **100 ms**. Preview the original and filtered curves together. Choose
   **Add trace** to overlay the result as `smooth`. Keep speed visible.
2. Choose **+ Chart → Formula**. Select `speed`, type `-`, select `smooth`
   and name the result `ripple`. Show the inferred unit, clock and a preview
   of valid samples. Put the residual on its own scale.
3. Measure peak-to-peak ripple, pin RMS and open **Analyze** on the residual.
   Use the same A–B interval to compare the original and filtered signals.
4. Save the workspace. Record the raw inputs and reopen the layout on the
   recording. The same formula runs on the recorded samples.

**Transform**, **+ Trace → Formula** and **+ Chart → Formula** open the
same editor. Presets fill in an editable expression. Offer named results
in the signal picker, including unused definitions. Keep the formula and
input list behind **Edit formula**. Show affected charts and dependent
formulas before applying a shared edit. Offer **Duplicate** for a variant.
Removing a trace keeps the definition. Block deleting a definition while
anything references it and list those references.

## Supported expressions

Each formula uses a single raw input timeline, including through other
formulas. This covers smoothing, scaling, unit conversion, counter differences
and residuals. Both operands of `speed - smooth` descend from `speed`.
They refer to the same observations even when timestamps repeat. Combining
independent watches needs a separate alignment decision.

| Expression | Meaning |
| --- | --- |
| `speed * 0.5`, `offset(speed, -2)` | Scale by a dimensionless constant or add a bias in the input unit. |
| `abs(speed)`, `-speed` | Magnitude or inversion, preserving the unit. |
| `convert(speed, "rpm")` | Convert rad/s to revolutions per minute using 60 / (2π). |
| `delta(counter)` | Subtract the previous observation before any float conversion. |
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
explicit conversion for a mean of wide integers that could lose precision.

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

A trailing window contains samples in `(t − width, t]` up to and including
the current observation. Require uninterrupted history back to the left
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
add their durations. A delta needs its preceding sample. On a replay seek,
fetch that history before the visible range, evaluate forward and crop the
result. In live and frozen views use all retained history available before
the range. When retention cuts a window short, show **Warming up**.
Zooming and moving A–B only change which outputs are inspected. With the
same history, timestamps, gap reasons and integer results must agree across
live, freeze and replay. Compare floating results within numerical tolerance.

## Desktop integration plan

The evaluator runs independently of RXUI. It reads bounded snapshots
and has no session handle. This adds no firmware
work, probe reads, protocol fields or MCAP channel types.

- **Identity.** Separate raw catalog IDs and derived IDs in the chart
  signal reference. Keep unresolved bindings explicit. Only raw references
  can index a discovery node or recording track. Keep those indices out of
  the file.
- **Validation.** Parse and type-check the dependency graph before applying
  an edit. Reject cycles with a path such as `smooth → ripple → smooth`.
  Recheck dependent types, units, axes and clocks. Commit definitions and
  placements as one undoable edit. Invalid drafts leave the last valid
  results running. Undo holds no samples or readers.
- **Evaluation.** Resolve visible outputs and their transitive inputs.
  Evaluate each needed definition once in dependency order on a worker.
  Share results across placements. Use a rolling queue for the mean.
  Coalesce live updates to the latest pending snapshot and publish a
  consistent set of results together. Discard obsolete jobs after edits,
  seeks, freezes or rebinds. Never block acquisition on rendering.
- **Presentation.** Provide a common scalar history view for raw and
  calculated samples, including break reasons. Adapt plotting, cursors,
  statistics and [frequency analysis](charts.md#find-oscillations) to it.
  Avoid narrowing results to the wire's `f32` or inventing device gaps.
- **Limits.** Start with 32 definitions, 256 syntax nodes per expression
  and depth 32 including dependencies. Bound each input and result to
  10,000 observations per evaluation, including warm-up. Reject a lookback
  beyond ten seconds. Keep the existing visible signal and watch limits.
  Report insufficient history when a count limit prevents warm-up.

## Planned workspace and recording integration

Use workspace version 2 for definitions. Version 2 fixes the expression
semantics above. Continue reading and saving raw-only version 1 layouts.
Infer the result type, unit and driver from the inputs. Store definitions
once, then refer to their keys in traces and measurement pins.

```toml
[derived.smooth]
expression = "moving_mean(speed, 100ms)"

[derived.ripple]
expression = "speed - smooth"
```

Save every referenced raw request, including inputs with no placements.
Resolve raw bindings first. A missing binding leaves its dependents in
place with a diagnostic such as `ripple → smooth → speed unavailable`.
Let the user rebind the raw input once. Reject malformed files and unknown
functions before opening any readers.

Use existing watched rows or recording fields. Previewing a formula never
starts a watch. Show the required raw watches before applying a workspace.
Warn before stopping an input that feeds a formula. Keep recording
independent. Check required inputs against the running watches before
capture and list any omissions. The [MCAP file](recording.md) holds the
raw observations. Keep the workspace alongside it to reproduce the math.

## Next passes

1. Add `rms(current, 250ms)` and `derivative(speed)`. The derivative uses
   successive differences divided by elapsed source seconds. A zero or
   negative interval gives a diagnostic break. Derive the output unit
   explicitly, for example rad/s².
2. Support `command - measured` across independent inputs in one session
   and clock domain. Save the driver and alignment policy. Default to
   exact source timestamps. Flag ambiguous duplicate matches. Offer
   previous-value hold only with an explicit maximum age. Never cross a
   gap or use a future sample. Show held age at the cursor. Equal times
   alone cannot guarantee a coherent hardware snapshot.
3. For live alignment, keep a driver position pending until each other
   stream has advanced far enough to decide the match or ended. Bound
   the pending history. Mark evicted undecided positions as incomplete.
   Exercise delayed delivery and replay seeks before enabling this mode.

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
