# Chart interaction and analysis

Interaction design for live and recorded [workspaces](workspaces.md).
The [desktop guide](desktop.md#arrange-charts) lists the controls available
today. The following sections also describe planned interactions.
A chart is one rectangle with a time axis. A trace is one signal drawn
there. The default view should answer three questions at a glance.
What is moving? What are the units? Am I looking at live or recorded time?

## First plot

Start with the signal browser, a chart stack and a collapsible watch table.
The shared toolbar shows the source, time span, **Live** or **Freeze**,
**Measure** and **+ Chart**. A replay tab keeps its transport and timeline.
Each chart has a title, an inline legend with values, **+ Trace** and a menu.
Keep the inspector closed until requested.

| Intent | Direct action | Keyboard or menu equivalent |
| --- | --- | --- |
| Plot a signal | Choose **Plot** in the browser. Create a chart below the focused one. Reveal an existing placement on a repeat. | Use the focused Plot button. Choose **Plot again** for a second placement. |
| Overlay | Drop a signal onto the plot area. Preview the destination scale and unit. | **+ Trace** searches watched signals, available fields and formulas. |
| Split a trace out | Drag its legend entry to the divider between charts. | **Move to → New chart**. **Copy to** keeps both placements. |
| Reorder or resize | Drag a chart header or divider. | Move up, move down, equalize heights or maximize in the chart menu. |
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
A future **Compare runs** action may align two runs by a chosen marker or
edge. Label the relative axis and offsets. A manual offset alone does not
establish synchronized clocks for calculations.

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

## Equations, transforms and scripts

**+ Trace → Formula** opens a single expression field. Insert signal names
from the picker. Show the inferred unit, time alignment, a short preview and
any error before applying. Start with presets for scale, offset, absolute
value and moving mean. Each preset produces an editable expression.
Name the result once and reuse it in charts, tables and other formulas.

| Expression | Use |
| --- | --- |
| `command - measured` | Tracking error in the inputs' common unit |
| `moving_mean(speed, 100ms)` | Trailing mean using source time |
| `speed - smooth` | Residual using an already named filtered signal |
| `derivative(speed)` | Change per second using actual elapsed time |
| `rms(current, 250ms)` | Rolling current magnitude |

Use a small typed expression language with a versioned function set.
Resolve signal names to stable IDs, reject dependency cycles and check
units before evaluating. Preserve raw integer precision for subtraction
before any floating conversion. Make lossy conversions explicit. Division
by zero, missing inputs and invalid time steps yield diagnostic gaps.
A bad edit leaves the last valid formula and its plots running.

Default to exact timestamps in one domain. Even a matching configured
rate does not guarantee alignment. For multiple rates let the user choose
a driving signal and an explicit previous-value hold with a maximum age.
Show that policy next to the formula. Never reach through a gap, clock
reset or schema boundary. Distinguish timestamp agreement from a coherent
hardware snapshot. Defer interpolation until the user can opt into its delay.

Stateful functions reset on segment boundaries. Warm up from preceding
raw samples on replay seeks. Mark insufficient history rather than filling
with zeros. Define trailing windows as (t − width, t]. The same segment
and warm-up inputs must yield the same result whether played, sought or
viewed live. Save formulas and their settings in the workspace. Capture
their raw inputs to MCAP. Report missing dependencies before recording.

Defer general scripting until expressions hit a concrete limitation.
A later script can consume typed sample windows and produce a declared
series or measurement. Require explicit enablement, bounded execution and
memory, deterministic replay and no device, file or network access.
Opening a workspace must never execute arbitrary code.

## Rendering and delivery

[Live watches](../crates/verlet-desktop/src/model.rs) and
[recorded fields](../crates/verlet-desktop/src/media.rs) feed the same
[chart layout](../crates/verlet-desktop/src/charts.rs). A placement
references a signal in its tab's immutable catalog. Chart edits and undo
hold layout data only. The live browser creates explicit watches. Automatic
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
