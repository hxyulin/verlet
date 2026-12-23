# Tuning experiments

An experiment compares a baseline and one candidate. Did increasing the
wheel speed gain reduce overshoot without slowing the rise? The operator
supplies the step. Verlet measures it. An experiment never commands motion,
applies gains or restores a set.

The desktop compares runs from completed [MCAP recordings](recording.md).
It needs no board, daemon, mock build or ELF. The
[desktop guide](desktop.md#compare-recorded-trials) walks through the PI
demo recording. This page states the rules. Capture at the bench is still
a [proposal](#proposed-bench-capture).

The [PI demo](parameter-tuning.md#compare-with-a-pinned-trial) pins one
complete trial in a live tab. An experiment adds a comparison that survives
closing the tab and works with ordinary command and feedback signals.

## Compare two recorded runs

1. Open a recording and choose **+ → Compare recorded runs…**. In replay, the
   trace menu's **Compare runs** opens the same dialog with that trace as
   the response.
2. Check the response. Verlet uses trial markers when available. For an
   ordinary step, choose the command. Verlet starts with a rising edge at
   the midpoint of the command's range, 200 ms before and 1,500 ms after.
   Choose **Adjust** to change the alignment, direction, level, hysteresis
   or window. Choose **Apply** after editing a value.
3. The dialog lists every step of the recording by source time. A step that
   cannot be measured shows its reason. Choose **Baseline** on one step and
   **Candidate** on another. Choosing a held step again releases it. The
   other run stays as it is.
4. For a candidate from another file, choose **Other recording**. The
   signals are matched by declaration and the settings are reused. The
   same file opened twice counts as one recording.
5. Name the comparison and save it. Changing the response, the command or
   the settings finds the steps again and revalidates both runs.

The overlay draws the baseline in dashed gray, the candidate in the trace
color and the command as a step. Both runs share a relative time axis with
zero marked. Hover reads each original trace at that offset. Zoom, playback
position and speed never reach the evaluation.

The strip shows **Baseline**, **Candidate** and **Change** for rise,
overshoot, settling and steady error. Change is candidate minus baseline,
in percentage points for overshoot. A missing value shows a dash and its
reason below the strip. Runs are never ranked by one score.

**Details** adds, per run, the timing uncertainty, command and start
values, sample count, peak, RMS error, integrated absolute error and the
[evidence](#evidence).

## How a run is cut

The evaluator reads the original typed observations from the recording
index, before any plot reduction. It reads a recorded scalar stream
directly and projects fields from a recorded parent. The response and the
command must be finite `f32` values or integers through 32 bits. Both must
carry the same unit, or neither may carry one.

- **Command step.** The [edge detector](charts.md#what-fires-the-trigger)
  runs over the command. Zero is the source time of the sample that fires.
  The interval since the previous command sample is the timing
  uncertainty. The command must hold one level before zero and one level
  from zero through the end. A ramp, noise on the command or a second step
  leaves the step listed with a reason.
- **Marked trial.** The dialog offers this method when the response's
  parent record also holds `command`, `trial` and `gains_changed`, recorded
  with the same binding, clock and rate. Any `trial_*` field is a reported
  gain. [Trial extraction](../crates/verlet-desktop/src/trials.rs) finds
  the trials. Zero is the first sample of a trial. This handles the PI
  demo, whose plant resets while its command stays constant.

Each run comes from one recording and one source clock. The command and
the response keep their own timestamps and rates. Offsets from zero are
never resampled. Neither MCAP receipt time nor write dispatch establishes
a control tick.

A command step uses the entered window for both runs. Marked trials use
the shorter of the two trial lengths and say so when the lengths differ by
more than one sample. A window follows the
[capture limits](charts.md#what-the-capture-holds) of 10 seconds and
10,000 events per stream.

A step is excluded when a required stream has no observation at or before
the window start, or none at or after its end. It is also excluded for a
gap, a non-finite value, a skipped or restarted sequence and a repeated or
decreasing timestamp. A marked trial is also excluded when the target
changed gains during it, when the command moved, or when no later trial
starts in the recording. The reason names the stream and the time. An
excluded step can still be held. It shows its reason and no metrics.

## How the response is measured

Both methods end in the same pure
[step measurements](../crates/verlet-desktop/src/trials.rs). A command step
takes the response samples from zero through the end and needs at least
two. Let `y0` be the first sample, `r` the final command and
`p = (y - y0) / (r - y0)`. This covers falling steps. Details shows `y0`
because a late first sample biases every normalized value. If the response
starts at the command, or beyond it against the direction of the command
change, the normalized metrics are withheld with that reason.

| Metric | Rule |
| --- | --- |
| Rise | First 90% crossing minus first 10% crossing. Each crossing is interpolated linearly between the two samples around it. Missing either leaves rise unavailable. |
| Overshoot | `100 × max(0, max(p) - 1)`. The peak is the first sample at the extreme. Zero overshoot alone does not imply tracking. |
| Settling | Earliest sample after which all samples stay within `abs(p - 1) ≤ 0.02`, including the entire final tenth. The offset counts from zero, so it includes any first-sample delay. Otherwise **Not settled in window**. |
| Steady error | Once settled, command minus the arithmetic mean of the last `max(1, floor(n / 10))` response samples. It keeps the sign and the original unit. |
| RMS error and integrated absolute error | RMS weights samples equally. The integral uses trapezoids over actual consecutive sample times in seconds. |

Values are processed in source order in `f64` and rounded only for
display. A change is the difference of the unrounded values. No sample is
extended to the end of the window and no crossing is inferred across a gap.

Each run is measured on its own. A numeric change appears only when both
runs agree on clock, units, signal types, requested rates, command levels
and step direction. Otherwise the strip keeps both results and names each
difference.

## Evidence

A comparison stands on the recordings alone. Everything here is optional.

- **Note.** One line per run about the bench, load or supply.
- **Provided set.** A [parameter set](parameter-sets.md) file that the
  operator associates with a run after the fact. Details lists the field
  changes between the two sets. A provided set shows what a file holds. It
  cannot establish what the controller used. A file that is not a
  parameter set is refused. A set that later goes missing or changes
  leaves the comparison intact.
- **Target reported.** The gains a marked trial published on its first
  sample.
- **Recorded writes.** A [recorded write](recording.md#recorded-writes)
  between the first and last response sample of a run is named with its
  outcome, including an unknown one. Journal entries that the recorder
  lost are named for every run of that file.
- **Build and boot.** Shown when the recorder verified the
  [firmware identity](firmware-identity.md) of the response stream. A
  matching build alone cannot identify a board or its load.

## The experiment file

Saving writes a `*.verlet-experiment.toml` manifest. Samples stay in MCAP
and parameter values in their own files. The workspace and MCAP formats
are unchanged. The repository holds a
[saved example](examples/pi-gain-step.verlet-experiment.toml).

| Scope | Saved data |
| --- | --- |
| Experiment | `format`, `measurement` (the version of the rules above), `name`, `method` and, for a command step, the slope, level, hysteresis and window in microseconds |
| Each run | Recording path and SHA-256, clock, and the anchor as recorded channel, sequence and source time. Each role names its channel, capability ID, ordered selectors, scalar type, unit, binding and rate. |
| Optional evidence | Note, verified build and boot IDs, and the provided set's path, SHA-256 and provenance |

The anchor never uses the trial counter, so a counter that wraps still
names one step. A path is relative when the file sits inside the
manifest's folder. Otherwise the manifest keeps the bare file name and
saving says that reopening will ask for the file.

Saving follows the [workspace save rules](workspaces.md#saving-and-recovery).
It replaces a manifest only if the file still holds what this window last
read or wrote. It never replaces another existing file.

Pass the manifest on the command line or choose **Open** in the desktop.
Opening it is offline. Verlet checks each recording's digest and
declarations, finds the steps again with the saved settings and resolves
both anchors.

- A recording that is absent offers **Locate**. Only a file with the saved
  digest stands in for it. The other run stays measured.
- A recording whose bytes changed needs a new selection.
- A manifest with another `format` is refused. One with another
  `measurement` version opens without results and cannot be saved over.

## Limits

- Each recording maps the same declarations. A second recording that names
  the response differently cannot be remapped by hand.
- The hover readout inspects the overlay. The chart's A–B
  [Measure](desktop.md#measure-a-time-interval) tool is not available on it.
- A comparison holds one baseline and one candidate. There are no
  multi-run statistics.
- Parameter revisions and capture issues are not recorded as evidence.
  They belong to bench capture.

## Proposed bench capture

Keep experiment state and the [single-shot trigger](charts.md#capture-on-a-trigger)
in the desktop. The [session owner](daemon.md#what-stays-in-the-desktop)
supplies watches, checked parameter operations and recording. Use the local
recorder for desktop sessions and a [recording job](recording.md#record-a-shared-session)
for daemon sessions.

1. Select the signals and optional parameters. Read fresh active values
   into a new set for this run. Start recording before arming. Wait for
   pre-trigger coverage, then let the operator perform the maneuver.
2. Collect through the requested window, finish the recording and resolve
   the observed edge in the file. Recorder and display cursors are
   independent. Match source time and command values, then save the file's
   own sequence. A missing or ambiguous match requires review. Analyze
   the finalized file with the evaluator described above.
3. Read the parameters again. Compare exact values and available revisions,
   check [build and boot](firmware-identity.md) continuity and inspect
   [recorded writes](recording.md#recorded-writes). A reset, conflicting
   evidence, a relevant write during capture, an unknown outcome or lost
   journal entries blocks attribution to a gain set. Keep the raw recording
   and show any missing identity or revision evidence.
4. Use the ordinary **Review** and **Write to target** workflow between runs. Capture
   the candidate from fresh reads. Cancellation, failure or closing a tab
   never retries writes or restores parameters. Restore requires its own
   review.

Matching endpoint reads warrant **Observed before and after** only. A
write can straddle the recording, and the host journal lacks the control
tick of application. Reserve **Target reported** for explicit trial
evidence such as the demo's initial gains and change flag. Keep boot and
revision evidence out of portable parameter sets.

Automatic excitation, gain search and remote experiment commands stay out
of scope. A comparison should work on an existing recording without
changes to firmware.

## Tests

The [comparison tests](../crates/verlet-desktop/src/experiment/tests.rs)
record mocks on a manual clock through the recorder and compare the files.

- The 100 Hz PI demo, recorded as one parent stream and as scalar streams
  in another order. With `ki = 10` and `kp` changing from 0.5 to 1.8 they
  reproduce 15.31% and 0.46% overshoot and 1,050 ms and 360 ms settling.
  The trial that spans the write is excluded and names the write.
- A speed loop with rising and falling command steps, a second step inside
  a window and a missing sample.
- Synthetic columns for a delayed first sample, a response at another
  rate, tied peaks, a missing 10% or 90% crossing, leaving the settling
  band, a flat response, and each exclusion.
- Stream order, recorder batching and the state of a replay tab leave the
  results unchanged.
- Saving and reopening, a moved recording, changed bytes, an absent set,
  a wrapped trial counter, a write with no reply and unknown versions.
