# Tuning experiments

**Proposal** for a baseline and one candidate. Did increasing the wheel
speed gain reduce overshoot without slowing the rise? The operator supplies
the step. Verlet measures it. An experiment never commands motion, applies
gains or restores a set.

The [PI demo](parameter-tuning.md#compare-with-a-pinned-trial) already pins
one complete trial in a live tab. Keep that shortcut. An experiment adds a
repeatable comparison that survives closing the tab and works with ordinary
command and feedback signals from a board.

## Compare recordings first

1. In replay, choose **Compare runs** from the response trace menu.
   Pick the command, edge direction, threshold, hysteresis and window.
   For a step from 0 to 10 rad/s, try a rising edge at 5 rad/s with 200 ms
   before and 1,500 ms after. Select a crossing and **Use as baseline**.
2. Choose another crossing in the same file or locate a second completed
   [MCAP recording](recording.md). Match the signal declarations and reuse
   the settings. List steps by source time with any exclusion reason.
   The operator selects the candidate.
3. Optionally associate a [parameter set](parameter-sets.md) and a short
   note about the bench, load or supply with each run. Show the exact
   field changes beside the results. A file supplied after the fact is
   labelled **Provided set**. It cannot establish what the controller used.
4. Save the pair. Replacing the candidate leaves the baseline intact.
   Revalidate both runs if the mapping, edge or interval changes.

Use the existing analysis area. Overlay the baseline in dashed gray, the
candidate in the trace color and the command as a step. Mark zero on a
relative time axis. The strip below shows **Baseline**, **Candidate** and
**Change** for rise, overshoot, settling and steady error. Change means
candidate minus baseline, with percentage points for overshoot. Show a
reason for a missing value. Never rank runs by a single score.

**Details** reveals the start values, sample counts, timing uncertainty,
peak, RMS error, integrated absolute error, evidence and exclusions.
[Measure](desktop.md#measure-a-time-interval) inspects each original trace
at the relative cursor position. Zoom, visibility and cursors never change
the evaluation interval.

## Define the window

Use the original typed observations before plot reduction. Resolve a
recorded scalar selection directly or project its fields from a recorded
parent. Start with finite `f32` and integers through 32 bits for measured
values. Require equal physical units, or two explicitly unitless signals.
Keep counters, sequence numbers and times as integers.

- **Command step.** Reuse the [edge detector](charts.md#what-fires-the-trigger)
  on the command. Zero is the firing sample's source timestamp. Report the
  interval since the previous sample as the detection uncertainty. Require
  a constant pre-step level, a single change in the chosen direction at
  zero and a constant new command through the end. A ramp, noise on the
  command or a second step leaves the overlay available with a reason.
- **Marked trial.** For the PI demo, reuse [trial extraction](../crates/verlet-desktop/src/trials.rs)
  with the trial counter, command, feedback, initial gains and change flag
  from one parent. Zero is the first sample of the new trial. Keep both
  boundary checks, same-timestamp joins and gain-change exclusions. This
  handles the demo's reset to rest even when its command stays constant.

Require one recording and one source clock per run. The command and
response may have independent timestamps and rates. Keep signed offsets
from zero without resampling. Host polls date observations. Neither MCAP
receipt nor write dispatch establishes a control tick.

Use one inclusive interval for both runs. Require observations bracketing
both ends on each required stream. For marked trials use the shorter common
duration and disclose truncation. Reuse the [capture limits](charts.md#what-the-capture-holds)
of 10 seconds and 10,000 events per trace. Use the recording index even
when the chart shows less. Exclude incomplete windows, gaps, non-finite
values, skipped sequences and repeated or decreasing timestamps in required
streams. Name the offending stream and time.

Measure each valid run independently. Show numeric changes only for the
same anchor method, clock kind, units, signal types, requested rates and
command levels. For marked trials match final command and step direction.
Disclose mismatches alongside the separate results. Show differing builds
and boots. A matching build alone cannot identify a board or its load.

## Calculate the response

Reuse the pure [step measurements](../crates/verlet-desktop/src/trials.rs)
for both paths. For a command edge, take response samples from zero through
the chosen end. Require at least two. Let `y0` be the first, `r` the final
command and `p = (y - y0) / (r - y0)`. This handles falling steps too.
Show the measured starting value because a late first sample can bias
the result. If the effective step is zero or points against the command
change, withhold normalized step metrics and explain why.

| Metric | Rule |
| --- | --- |
| Rise | First 90% crossing minus first 10% crossing. Interpolate linearly between the two samples bracketing each crossing. Missing either leaves rise unavailable. |
| Overshoot | `100 × max(0, max(p) - 1)`. Mark the first sample at the extreme. Zero overshoot alone does not imply tracking. |
| Settling | Earliest sample after which all samples stay within `abs(p - 1) ≤ 0.02`, including the entire final tenth. Show its offset from the anchor, including any first-sample delay. Otherwise report **Not settled in window**. |
| Steady error | Once settled, command minus the arithmetic mean of the last `max(1, floor(n / 10))` response samples. Keep the sign and original unit. |
| RMS error and integrated absolute error | Weight samples equally for RMS. Integrate absolute error by trapezoids over actual consecutive sample times in seconds. |

Process in source order in `f64` after validation. Round only for display.
Subtract unrounded results only when both are available. Never extend a
sample to the end of the interval or infer a crossing across a gap.

## Save and reopen

Use a versioned `*.verlet-experiment.toml` manifest. Keep samples in MCAP
and parameter values in their existing files. No workspace or MCAP format
change is required.

| Scope | Saved data |
| --- | --- |
| Experiment | Format and measurement versions, name, anchor method, typed edge settings and window in microseconds where applicable |
| Each run | Relative recording path and SHA-256. Map roles to channels, capability IDs, ordered selectors, scalar types, units, bindings, clock and rates. Identify the anchor by channel, sequence and source time, even when a trial counter wraps. |
| Optional evidence | Relative parameter-set path and SHA-256, provenance, operator note, observed build and boot IDs, before and after revisions and capture issues |

Follow [workspace path and save rules](workspaces.md#saving-and-recovery).
Offer **Locate** for missing files. Changed bytes require a new selection.
A missing set still allows signal analysis. Verify file digests and
declarations before recomputing with the recorded method version. An
unknown version leaves results unavailable. Opening a manifest is offline.

## Then capture at the bench

Keep experiment state and the [single-shot trigger](charts.md#capture-on-a-trigger)
in the desktop. The [session owner](daemon.md#what-stays-in-the-desktop)
supplies watches, checked parameter operations and recording. Use the local
recorder for desktop sessions and a [recording job](recording.md#record-a-shared-session)
for daemon sessions once the desktop can join them.

1. Select the signals and optional parameters. Read fresh active values
   into a new set for this run. Start recording before arming. Wait for
   pre-trigger coverage, then let the operator perform the maneuver.
2. Collect through the requested window, finish the recording and resolve
   the observed edge in the file. Recorder and display cursors are
   independent. Match source time and command values, then save the file's
   own sequence. A missing or ambiguous match requires review. Analyze
   the finalized file with the same evaluator used offline.
3. Read the parameters again. Compare exact values and available revisions,
   check [build and boot](firmware-identity.md) continuity and inspect
   [recorded writes](recording.md#recorded-writes). A reset, conflicting
   evidence, a relevant write during capture, an unknown outcome or lost
   journal entries blocks attribution to a gain set. Keep the raw recording
   and show any missing identity or revision evidence.
4. Use the ordinary **Review** and **Apply** workflow between runs. Capture
   the candidate from fresh reads. Cancellation, failure or closing a tab
   never retries writes or restores parameters. Restore requires its own
   review.

Matching endpoint reads warrant **Observed before and after** only. A
write can straddle the recording, and the host journal lacks the control
tick of application. Reserve **Target reported** for explicit trial
evidence such as the demo's initial gains and change flag. Keep boot and
revision evidence out of portable parameter sets.

## Acceptance checks

- Replay the [100 Hz PI fixture](../crates/verlet-desktop/src/trials/tests.rs)
  from both parent and scalar channels. With `ki = 10` and `kp` changing
  from 0.5 to 1.8, reproduce 15.31% and 0.46% overshoot and 1,050 ms and
  360 ms settling. Skip the mixed trial.
- Cover a falling step, flat response, tied peaks, missing 90% crossing,
  exit from the settling band, delayed first sample and unequal rates.
  Verify that seeking, playback speed and delivery order across streams
  leave the results unchanged.
- Exercise gap and reset exclusions, a wrapped marker, a moved recording,
  a changed file, an absent set and a lost write reply. Reopening an
  experiment must work with no daemon, device or ELF.

Defer automatic excitation, gain search, multi-run statistics and remote
experiment commands. The first comparison should work on an existing
recording without changes to firmware.
