# Chart interaction and analysis

Interaction design for live and recorded [workspaces](workspaces.md).
The [desktop guide](desktop.md#arrange-charts) lists the controls available
today. The following sections also describe planned interactions.
A chart is one rectangle with a time axis. A trace is one signal drawn
there. The default view should answer three questions at a glance.
What is moving? What are the units? Am I looking at live or recorded time?

## First plot

Start with the signal browser, a chart stack and a collapsible watch table.
The shared toolbar sits in the header of the Analysis panel. It shows the
page, the source, time span, **Live** or **Freeze**,
**Measure** and **+ Chart**. A replay tab keeps its transport and timeline.
Each chart keeps its title, legend, **+ Trace** and menu on one line.
Show values while the pointer is over the plot. Keep gaps and failures
visible even when the pointer leaves.
Keep the inspector closed until requested.

| Intent | Direct action | Keyboard or menu equivalent |
| --- | --- | --- |
| Plot a signal | Drag a Browser signal to a plot or choose **Plot**. | Use the **Plot** arrow to pick a destination. |
| Overlay | Drop a signal onto the plot area. Preview the destination scale and unit. | **+ Trace** searches watched signals, available fields and formulas. |
| Move a trace | Drag its legend name onto another plot. Hold Alt or Control to copy. | Choose **Move or copy…** then **Move** beside **New chart** to split a trace out. **Copy** keeps both placements. |
| Reorder or resize | Drag a chart title above, below or beside another chart. Drag a divider to resize. | Use the chart menu or focus a divider and press the arrow keys. |
| Inspect one signal | Select its legend name. A popover opens beside the entry. | Enter on the focused legend name. Escape dismisses. |
| Reduce clutter | Toggle the legend swatch to hide a trace. Solo from its menu. | Toggle with Space on a focused swatch. Solo again restores the previous set. |
| Inspect time | Hover for a linked vertical guide. Drag the plot to pan. Wheel over the plot zooms at the pointer. | Arrow keys step samples when inspecting. Home fits the available history. |
| Adjust a scale | Drag its tick labels to pan, wheel on them to zoom, double-click to restore Auto. | The axis menu offers Auto, Fixed, Symmetric, Include zero and Fit selection. |

**+ Chart** opens a signal picker and creates the chart on selection.
The **+ Trace** picker previews units, source and rate. If adding a signal
requires a new subscription, show the proposed rate and binding before
starting it. Dismissal leaves the chart unchanged. Plot edits support undo.
Undo never repeats a device operation.

The swatch controls only one placement. Removing a chart keeps explicitly
watched rows. A signal added only for plotting releases its reader when
the last trace or calculation no longer needs it. Show dependent charts
before stopping a shared watch. The recorder has independent readers.
A stopped trace keeps its last history and a stopped label.

## Make overlays legible

A single axis is the default. Compute its range from the union of visible
finite samples for every assigned trace. Expand immediately on excursions
and shrink with hysteresis while following. Freeze locks the range.
Fixed limits show clipped counts and edge indicators. A hidden trace has
no effect on scaling. If all traces are hidden, keep the chart and its legend.

- Matching units share a scale. Explicit conversions such as A to mA
  change the display and cursor labels. Preserve the raw value and unit.
- For a second unit, offer **Right axis** or **New chart**. Always show
  the right unit and a side indicator on each legend entry. Independent
  scales for the same unit require explicit selection. Never normalize
  unrelated traces to make their curves line up.
- Keep two visible Y axes per chart initially. Offer a linked chart for a
  third unit. Unknown units require an explicit choice. Booleans default
  to a stepped digital lane. Offer steps for setpoints and points for
  sparse samples. Never bridge gaps or non-finite values.
- Use a color plus a line sample and text for every trace. Highlight the
  matching axis on legend focus. Collapse overflow into a searchable list.
  At narrow widths, move secondary actions to the menu and put the
  inspector below the chart. Keep units, gap markers and time visible.

Time groups link pan, zoom, cursor and freeze across charts within a
session and clock domain. A single overlay requires a shared time base.
Keep target, host and different sessions separate by default. On replay,
the transport uses host receipt time while the axis uses source time.
In replay, [Compare runs](tuning-experiments.md) aligns responses to a
recorded trial marker or a command edge. The relative axis applies only to
that comparison. It does not synchronize clocks for formulas.

## Measure an interval

Hover alone never freezes acquisition. Show the nearest real sample
and its timestamp for each trace. Mark missing values inside gaps and
outside the trace's extent. Keep the vertical guide at the requested time.
A sample dot shows where the selected observation actually occurred.

**Measure** freezes the visible time group or pauses replay and places
two draggable vertical cursors, A and B, around the middle half of the
visible data. Alternatively, Shift-drag selects the interval directly.
A and B snap to real samples on the focused trace. Arrow keys nudge the
focused handle. Drag the shaded region to move both. The range is shared
across linked charts. **Done** closes the inspector and keeps the view
paused. **Live** resumes following. Recording and the Latest column continue.

The measurement strip starts with Δt, Δy, minimum, maximum and mean for
the selected trace. Choose another legend entry to reuse the interval.
Selecting an extremum places a marker at its actual sample. **More** opens
a table with one row per visible trace. Pin just the desired measurements
below a chart. Allow named point markers and horizontal reference lines
for limits. These are annotations and have no write path.

| Measurement | Definition |
| --- | --- |
| Δt and Δy | B minus A. Show the actual timestamps used. Report an unavailable delta if either value is missing. |
| Time midpoint | A time plus half the signed interval. Mark the nearest sample and show its actual time. |
| Midrange | Halfway between minimum and maximum values. A horizontal line. |
| Min, max, peak-to-peak | Finite extrema with first occurrence times, and max minus min. |
| Mean, RMS, standard deviation | Arithmetic sample mean, root mean square and population deviation. Offer time weighting separately for irregular samples. |
| Period and frequency | For repeated crossings of the same edge, estimate period from successive crossing intervals. Label 1/abs(Δt) as cursor reciprocal unless the user specifies the cycle count. |

Use the inclusive interval between the two timestamps. Compute from original
samples before rendering or pixel reduction. Report valid count, missing
observations and invalid values. Distinguish a partial range from complete
coverage. Do not impute missing values. Use exact integer comparisons and
differences for counters, with an explicit rounding policy for aggregates.
Empty ranges display an explanation. One sample has no period.

The [desktop controls](desktop.md#measure-a-time-interval) use the
[measurement engine](../crates/verlet-desktop/src/measure.rs). It computes
over the retained observations. Integer extrema, sums and differences
remain exact. Integer means and midranges round to six decimal places,
with ties away from zero. RMS and population deviation use floating point.
For integer deviation, subtract the first integer before conversion.
Boolean values count as zero or one. The arithmetic mean weights each
sample equally. A missing endpoint, a gap or a non-finite sample marks
the result partial. Missing counts include gap records starting inside
the interval.

### Find oscillations

[Analyze](desktop.md#analyze-a-trace) runs on a snapshot of the focused
trace between the inclusive cursors, or the visible window without cursors.
The [analysis worker](../crates/verlet-desktop/src/analysis.rs) uses the
original events before drawing reduces them to pixels. Closing the dialog
or replacing a calculation discards its pending result.

**Frequency** arms below the lower hysteresis limit, records the rising
crossing of the level and confirms it at the upper limit. Numeric crossings
use linear interpolation. Boolean edges use the first high timestamp.
Minimum separation applies between accepted crossings.

Missing or invalid events, skipped sequence numbers and non-increasing
timestamps break runs. Show the run with the most accepted crossings.
Require three complete cycles. Report the reciprocal of the median period
only when every period is within 15% of it. Keep the markers and period
range visible for unstable timing.

**Spectrum** requires at least 16 finite samples in a single uninterrupted
run. Divide the elapsed source time by the number of intervals to get the
sample period. Both the individual intervals and the deviation from the
uniform grid must stay within 2% of a period or 1 µs, whichever is larger.
Verlet does not resample the trace.

The worker removes the mean, applies a periodic Hann window and computes
a one-sided [periodogram](https://docs.scipy.org/doc/scipy/reference/generated/scipy.signal.periodogram.html).
Divide squared FFT magnitudes by the sample rate and sum of squared window
weights. Double all bins except DC and the even-length Nyquist bin.
Bin spacing is the measured rate divided by the sample count.

The display spans 80 dB below the strongest non-DC peak. List up to five
local peaks in that range. Prominence measures the drop to the higher of
the two surrounding valleys, stopping at a higher peak or the boundary.
The last bin uses the left valley. The readout caps at 120 dB.

A possible fundamental is the lowest listed peak that pairs with a second
through sixth harmonic within one bin. The pair must include the strongest
peak. Each needs at least 3 dB prominence, 32 times the median non-DC
density and at least 0.1% of the strongest peak's density. Unrelated tones
can also meet this test. A lone peak leaves the fundamental unconfirmed.

## Capture on a trigger

A live tab holds one single-shot trigger. It waits for a watched signal to
cross a level, keeps a set time before and after that sample for every
watch on the same clock, then freezes the tab on the result.

Try it on the demo. The speed crosses 10 rad/s upward every two seconds.

```sh
cargo run -p verlet-desktop --features mock --locked
```

1. Select the `state.speed` legend name and choose **Trigger…**.
2. Enter level `10` and hysteresis `0.5`. Keep 200 ms before and 800 ms
   after. Choose **Arm**. The charts keep following live data.
3. At the next crossing the strip shows **Collecting**, then **Triggered**
   with the source time of the trigger sample. The tab freezes on the
   captured window and a vertical marker shows that sample in every chart
   on the clock.
4. **Live** resumes and restores the earlier time span. **Show capture**
   returns to the window. **Rearm** leaves the capture and waits for the
   next crossing. **Clear** drops the capture.

**Stop** disarms a waiting trigger. During collection it keeps what has
arrived. If you froze the view yourself before the trigger fired, your view
stays and the strip offers **Show capture**. A tab in the background
captures and freezes without being selected. Replay and offline tabs have
no trigger. Workspace files store neither the settings nor the capture.

### What fires the trigger

- A rising edge needs one sample at or below level minus hysteresis. It
  fires on the first later sample at or above the level. A falling edge
  needs a sample at or above level plus hysteresis and fires at or below
  the level. A blank hysteresis is zero.
- The hysteresis is one-sided. [Frequency](#find-oscillations) uses a band
  on both sides of its level and confirms a crossing at the far limit.
- The trigger time is the timestamp of the sample that fired. Verlet does
  not interpolate between samples. The signal crossed after the previous
  sample and no later than this one.
- A gap, an invalid or non-finite value and a skipped sequence number all
  cancel the approach. The trigger never fires across lost samples. The
  next crossing needs a new sample beyond the hysteresis limit.
- Integer signals compare exactly, including counters above 2⁵³. A bool
  has no level. Rising fires on the first true after a false.
- Samples received before **Arm** are history. They can fill the window
  before the trigger but cannot start an approach.

### What the capture holds

- Every watch that was running on the trigger's clock at **Arm**. The
  capture reads the histories the desktop already keeps. It adds no watch,
  changes no rate and sends no read. Watches on the other clock freeze as
  they do with **Freeze**.
- Events with a source time from the trigger time minus **Before** through
  the trigger time plus **After**, both inclusive. Samples that share the
  first or last timestamp are all kept. The bounds stop at zero and at the
  end of the clock. Gaps stay where they happened.
- Each trace completes when that stream delivers an observation past the
  end of the window. Verlet compares source timestamps only, so late or
  batched delivery of one stream does not change what another keeps.
- **Before** plus **After** can be at most 10 s. Each captured watch must
  fit 10,000 events at its requested rate, counting both endpoints. At
  1 kHz, a 9,999 ms window fits exactly. A burst beyond the limit keeps
  the first 10,000 events of a trace.
- If you remove or replace the trigger watch, rearm before capturing again.
  A replacement watch cannot display samples from its previous reader.
- Formulas recalculate from the captured inputs. Measure, Analyze and the
  [desktop snapshot](desktop-ipc.md) read the frozen window as usual.

The strip names every trace that is incomplete and why.

| Note | Meaning |
| --- | --- |
| history starts late | The watch started, or its history was cut, after the window began |
| stream ended, stream failed | The stream finished inside the window |
| watch stopped | The watch was stopped, removed or replaced with another rate or binding |
| stopped early | You chose **Stop** before this stream passed the end of the window |
| cut at 10000 events | The window held more events than one history keeps |
| history overrun | The history dropped events before the capture read them |

A stream that goes silent never passes the end of its window. The strip
shows **Waiting for** with its name until you choose **Stop**. A trigger
whose own watch stops, is replaced or ends before firing disarms and says so.

### Implementation

The [detector](../crates/verlet-desktop/src/trigger.rs) is a pure function
of one stream's events. The [capture](../crates/verlet-desktop/src/acquire.rs)
aligns to an anchor, which is a time on one source clock. It does not
depend on the detector, so another feature can start one from its own
anchor. The
[display pump](../crates/verlet-desktop/src/reader.rs) advances both after
each pass over its readers, with a cursor into each bounded history. The
result does not depend on frame timing, batch size or the selected tab.
The [tab state](../crates/verlet-desktop/src/scope.rs) freezes on immutable
snapshots with a new generation and reuses the pinned time for the marker.

```sh
cargo test -p verlet-desktop --features mock --locked trigger
cargo test -p verlet-desktop --features mock --locked acquire
cargo test -p verlet-desktop --features mock --locked scope
cargo test -p verlet-desktop --features mock --locked native_controls_for_triggers -- --ignored
```

Either-slope, state and expression conditions, normal and auto modes, a
level line on the chart and control from the CLI and MCP remain future work.

## Equations, transforms and scripts

[Trace transforms](desktop.md#transform-a-trace) work on live and recorded
signals. They share a [formula editor](desktop.md#write-and-edit-a-formula).
**Transform** starts from a trace and fills in a preset. **+ Trace → Formula**
starts with an expression. Preview the result, inferred unit and timing
before applying. Keep raw signals available alongside the results.

Start with a single input timeline. Overlay `moving_mean(speed, 100ms)` as
`smooth`, then plot `speed - smooth` in a second chart. A named result can
feed multiple charts and formulas. The [example](examples/analysis.verlet.toml)
shows how [workspace version 2](workspaces.md#version-2) stores the definitions.

For [independent inputs](multi-input-formulas.md), **Use as driver**
selects the input that sets the sample times. A pending tail contributes no points to the plot, pins,
cursor statistics or spectrum. [Workspace version 3](workspaces.md#version-3)
keeps the driver and matching policies.

Defer general scripting until expressions hit a concrete limitation.
A later script can consume typed sample windows and produce a declared
series or measurement. Require explicit enablement, bounded execution and
memory, deterministic replay and no device, file or network access.
Opening a workspace must never execute arbitrary code.

## Rendering and delivery

[Live watches](../crates/verlet-desktop/src/model.rs) and
[recorded fields](../crates/verlet-desktop/src/media.rs) feed the same
[chart layout](../crates/verlet-desktop/src/charts.rs). A placement
references a raw field, derived signal or unresolved request in its tab. Chart edits and undo
hold layout data and immutable definitions. The live browser creates explicit watches. Automatic
reader release for plot-only signals remains future work.

The [shared view](../crates/verlet-desktop/src/view/charts.rs) resolves one
time range per clock and one scale per axis. It uses one retained
[RXUI plot](../crates/verlet-desktop/src/plot.rs) per chart. Each trace
uses first/min/max/last reduction per pixel and continuous run. Boolean
traces use steps. A shared integer origin preserves small counter changes
before conversion to display coordinates. Geometry excludes the cursor.
Recorded placements reuse the projected data for the same field and window.
Ranges currently fit the visible samples on each redraw.

Run expensive calculations off the UI thread. Key results by source
generation, segment, input range and expression version. Discard stale
results after a seek, edit or rebind. Bound work and memory independently
of acquisition. Benchmark frame time, input latency, dropped observations
and retained memory with 32 watched fields and a concurrent recorder.

1. **Placement.** Overlay two same-unit signals, move a third to the right
   axis, split a chart, copy a trace and undo. Test live and replay with
   keyboard controls and at the minimum window size. Count one compatible
   source acquisition per deadline.
2. **Measurement.** Select a spike shorter than a pixel. Verify its exact
   value and time before and after zoom. Cover counter values above 2⁵³,
   clipped traces, unequal rates and a gap between A and B.
3. **Computation.** Check formulas against known inputs, replay after a
   backward seek and verify a failed edit leaves valid results untouched.
   Test crossings and spectra on known tones, noise, jitter and gaps.
