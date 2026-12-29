# Parameter tuning

Use [parameter sets](parameter-sets.md) to save a baseline, review changes
and restore selected values. Opening a set never writes to the board.
Use the editor below to apply an individual change.

The **PI tuning demo** runs a writable PI speed controller locally. The original
**Demo** keeps its read-only gains and independent waveform. Both are
available with the `mock` feature.

```sh
cargo run --locked -p verlet-desktop --features mock
```

## Edit in Table

Choose **Panels → Table**.
Type a name such as `motor.config` in the PI tuning demo and press Enter.
Turn on **Allow editing** for this session.
Click the value of `kp` or Tab to it.
Type `1.8` and press Enter to write.
Escape cancels the draft.
Leaving the field also cancels it.
The switch applies to all tabs on this session.
A new session starts read only.
Workspaces never save this permission.

Table reads the active value just before a checked write.
A record write keeps the other fields from that read.
A changed baseline rejects the write.
**Verified** means the readback matched.
**Undo** makes another checked write of the previous field value.
It refuses to overwrite a field that changed since verification.
After **Unknown outcome**, check the target before making another edit.
Table never retries a write.

SDK parameters use the firmware route.
A direct ELF scalar uses the [RAM edit](#edit-a-scalar-in-ram) route.
The first submission adds the RAM binding to the direct session.
Like other RAM bindings, it remains available in Tuning until disconnect.
Turning off **Allow editing** blocks further Table edits.
A service session can use RAM bindings enabled at attach.
It cannot enable another RAM binding while connected.

## Edit an SDK parameter

Choose **Connect** with the matching ELF. Select a parameter in the
**Browser** and choose **Edit in Tuning**, or select it in the **Tuning**
panel. This reads the current value. Change the draft and choose **Write to
target**. Selecting a row in the Browser reads nothing. The menu above the
search field narrows the tree to **Parameters**.
The `swd-parameter` binding sends a request to the firmware. A declaration
with only a read mirror stays read-only. An active desktop session can also
serve edits through the shared CLI and MCP tools.

With [firmware identity](firmware-identity.md), each edit retains its boot
and original slot revision. An intervening change away and back still
invalidates the edit. Choose **Read again** after a checked write to start another
edit. If the board restarts, reconnect before editing. A matched build
with an unknown boot ID allows observation only for SDK parameters.

Without firmware identity, an external reflash can leave a session using
addresses from an older build. Disconnect before flashing with another tool.
Reconnect with the matching ELF and read the values again before editing.
The file digest on a flash plan cannot identify the running board.

For parameters with declared bounds, the editor shows the inclusive range
beside the type and unit. An invalid draft disables **Write to target**. For a pair
of allowed values such as drive direction, select a button to change the
draft. Neither selection writes to the board until you choose
**Write to target**.
An out-of-range reading stays visible. A missing range means the ELF
provides no limit for the editor. Firmware can still reject a request.

With the desktop disconnected, use a standalone probe session. For example,
on the tunnel infantry chassis with the initial drive gain of 1.2, run

```sh
verlet --elf "$ELF" --chip STM32H723VG capabilities --json
verlet --elf "$ELF" --chip STM32H723VG --probe "$PROBE" read tuning.drive.kp
verlet --elf "$ELF" --chip STM32H723VG --probe "$PROBE" write tuning.drive.kp 1.3 --expect 1.2 --json
```

A changed baseline cancels dispatch. Firmware can reject an edit on its
control tick. Success reports `verified` only after matching readback.
After a lost reply, a pending edit can still apply. Check the board and
read again before making another edit. Changes last until reset.
The [SWD mailbox](firmware-sdk.md#write-over-swd) supports one finite
`f32` at a time. Use the matching firmware build. Never mix direct RAM
edits and SDK writes to the same field.

## Edit a scalar in RAM

Use this debugger workflow only with a known firmware image and initialized,
writable storage. A probe can change controller state immediately. Check that
the bench can tolerate the change. The host cannot prove the running build,
the initialization state of a static cell or whether the compiler reloads it.

1. In **Connect** or **Symbols**, select one direct scalar in the ELF.
   Alternatively enter a verified address, ID and scalar type in **Address**.
2. Choose **Enable RAM edit**. This selects the parameter in the Browser without a
   store or a new watch. An existing read-only ID keeps its access. Use a new ID
   for the edit if you already watch the field.
3. Choose **Edit in Tuning** to read the value. Change the draft and choose
   **Write to target**. **Restore** stages the previous value. Write again to
   send it.

Write access lasts for that session. Saving a hardware workspace does not
save it. With [desktop sharing](desktop-ipc.md) on, local clients can also
apply these parameters. The parameter descriptor reports
`"write_binding":"debug-ram"`. Clients cannot enable new RAM edits over IPC. A
[service session](daemon.md) gets them only when it is attached, and only with
private access.

For a standalone command, use a single named scalar or a single
`--memory` declaration. Read it first. The example assumes an initialized
`f32` field named `kp` and a verified current value of 0.5.

```sh
cargo run -- --chip "$CHIP" --probe "$PROBE" --elf "$ELF" \
  --symbol controller --member kp read gain --json
cargo run -- --chip "$CHIP" --probe "$PROBE" --elf "$ELF" \
  --symbol controller --member kp write-ram gain 0.6 --expect 0.5 --json
```

The command requires `--expect`. A fresh read must match the baseline
exactly. A stale value returns `ram_conflict` without writing. An identical
replacement returns `unchanged`. Otherwise the probe issues one native-width
store, flushes it and reads the scalar again. Matching bits return `verified`.
A mismatch returns `ram_mismatch`. A failed verification returns
`ram_unverified`. Loss of the store acknowledgement returns `outcome_unknown`.
Read again after a failure. Verlet never retries a store.

The comparison, store and readback are separate transfers. Firmware can race
them, overwrite a value on the next tick or use a cached copy. Readback
confirms only the bytes the probe saw. This path bypasses firmware limits,
revision checks, persistence and control-tick acknowledgement.

Rust clients explicitly call `MemorySignal::into_debug_parameter`, use
`ProbeMemory::layout_entries` and call `Session::write_checked`. Ordinary
watches stay read-only. Use `ElfIndex::resolve_edit` for named selections.
The ELF path rejects SDK mirrors, tags, guarded payloads and union
interpretations. A recognized Rust `MaybeUninit::value` storage step is
allowed. Explicit addresses carry no DWARF evidence. Pointer chains,
offsets, type overrides and overlapping writable ranges are unsupported.

## Edit beside the plot

1. Choose **+ → PI tuning demo**. The Browser selects `motor.config`.
   The plots show measured speed and a 10 rad/s command. The simulated
   plant starts from rest every 1.5 seconds.
2. Choose **Edit in Tuning** to read the gains. In **Draft**, change `kp` from 0.5 to 1.8. Leave `ki` at 10. Typing,
   pressing Enter, moving focus and undoing a text edit leave the controller
   alone. The editor stays below the list. **×** closes it and keeps
   the draft. An amber dot marks rows with unsent changes. **Discard**
   drops the current draft.
3. Choose **Write to target**. Verlet sends one complete record. **Verified** means
   the target acknowledged it and a fresh read matched both gains. Watch
   the next complete step to see the change in overshoot, or
   [pin a trial](#compare-with-a-pinned-trial) first to measure it.
4. After a successful write, **Restore** stages the previous configuration.
   If you started another edit, choose **Discard** first to reveal **Restore**.
   Review both fields and write again to send them.

Select other rows, filter or search without losing edits. A row with a
draft shows the number of edited fields. Search by
capability ID, path or field. **Read again** reads the whole active value.
Freezing the chart leaves the controller and parameter editor live. Replay
and offline tabs have no write destination. Saving a workspace saves layout,
not draft or active gains. Reopening, reconnecting and chart undo send no writes.

Tabs on one session share observations and the latest attempt. Each keeps
its own draft. If a sibling field changed, **Use new baseline** keeps your edits and
takes untouched values from the latest record. If both writers edited the
same field, choose **Keep draft** or **Use active** for it. Review the result
before writing. **Discard** accepts the whole active record.

## Compare with a pinned trial

A trial is one run from rest, 1.5 seconds long. The strip under the speed
chart measures the latest complete trial. The demo watches four more
fields of `motor.state` for it at 100 Hz, without plotting them.

1. Wait for the **Latest** row. The trial that was running when the tab
   opened has no observed start, so the first row appears after 3 seconds.
2. Choose **Pin trial**. The desktop copies the latest complete trial. It
   draws the copy in gray from the start of every trial that follows.
3. Change `kp` to 1.8 and choose **Write to target**. The strip reports the running
   trial as skipped because its gains changed. The next whole trial fills
   the **Latest** row, at most 3 seconds after the write.
4. Compare the two rows. Overshoot falls from 15.31% to 0.46% and settling
   from 1050 ms to 360 ms. Rise time stays near 220 ms.
5. Choose **Unpin** to remove the reference. Pin again to replace it.

| Column | Definition |
| --- | --- |
| Gains | The pair that computed the trial's first tick, as the target reported it |
| Rise | Time from 10% to 90% of the step, between linearly interpolated crossings |
| Overshoot | Excursion past the command as a percentage of the step |
| Peak | Value and offset of the first extreme sample |
| Settling | Offset of the first sample from which all stay within 2% of the step. The last tenth of the trial must qualify |
| Steady error | Command minus the mean of the last tenth of the trial, once settled |
| RMS error | Root mean square of command minus speed, one weight per sample |
| IAE | Trapezoidal integral of the absolute error, in rad |

The step runs from the trial's first sample to the command. A dash means
the samples cannot support the value. Weak gains that never reach 90% have
no rise time. With both gains at zero the speed stays flat, and the trial
still counts.

Both rows measure the same span of source time from their own first
sample. If the trials differ in length by more than one sample, the strip
says how much of them it compared. Nothing is resampled or filled in.

Only complete trials are pinned or compared. A trial is excluded when

- the history holds no sample of the trial before it, or no later trial
  has started
- a sample is missing or invalid, a sequence number skips or a timestamp
  repeats, in any of the six fields
- the target reported a gain change at or before one of its samples
- the command moved

A trial starts somewhere in the sample interval before its first sample,
10 ms at 100 Hz. That shifts every offset by up to 10 ms. It also moves
the baseline: a trial sampled 7 ms late starts from 0.18 rad/s and reads
15.6% overshoot.

The reference belongs to its tab. It outlives the 10 second chart history.
A frozen chart keeps the strip and the overlay at the frozen samples.
Closing the tab drops the reference. Saved workspaces, shared snapshots,
the CLI and MCP do not include it. Pinning sends nothing to the target.
Hiding the speed trace or removing one of the six `motor.state` watches
hides the strip.

To revisit a comparison after closing the live tab, record all six fields
or their `motor.state` parent. The [offline walkthrough](desktop.md#compare-recorded-trials)
includes a recording of the gain change above.

## Shared desktop, CLI and MCP

**Share → Share all tabs with local apps** lets any application running as the
same user explicitly change writable parameters. No extra prompt appears.
Local editing works with sharing off. See [desktop IPC](desktop-ipc.md)
for discovery and setup. Select the live tab and close any dialog before
applying. Use the tab's `share_id` as `TAB`.

```sh
verlet desktop parameter list "$TAB"
verlet desktop parameter read "$TAB" motor.config --json
# Set EDIT to parameter.edit_id from the read.
verlet desktop parameter apply "$TAB" motor.config --edit "$EDIT" --set kp=1.8 --json
verlet desktop parameter status "$TAB" "$EDIT" --json
```

For multiple parameters, [review a set and select its rows](parameter-sets.md#cli-and-mcp).
Repeat `--set` for multiple fields. Use `--value` for a scalar root. A remote
client submits its own changes. It never submits the desktop user's draft.
MCP takes the same arguments as the [typed client](../crates/verlet-inspect/src/parameters.rs).
For example, call `desktop_apply_parameter` with the IDs from discovery and read.

```json
{
  "share_id": "<share-id>",
  "id": "motor.config",
  "edit_id": "<edit-id>",
  "changes": [{"field":"kp","value":"1.8"}, {"field":"ki","value":"8"}]
}
```

Omit `field` for a scalar. Supply input values as text. The host parses
each at its declared width and preserves untouched fields. Responses use
[typed scalars](desktop.md#share-a-desktop-snapshot), including decimal
strings for wide integers and floats.

A read issues an edit ID only for an editable parameter. The desktop keeps
the complete baseline with its tab, sharing interval, session, capability,
schema and bindings. It retains up to 128 edits. Unsubmitted IDs expire
after two minutes and may be evicted earlier to free space. Pending attempts
stay available. Completed attempts expire two minutes after completion.

After a lost reply, query **status** with the original ID. Submitting the
same changes again with that ID returns the existing attempt. Different
changes require a fresh ID once a submission has started. An expired ID
cannot dispatch work. Switching sharing off revokes all remote IDs and
cancels remote writes that have yet to dispatch. A dispatched write may
still finish. Check its outcome locally.

## What can be edited

[Capability discovery](capabilities.md) uses the live operations and bindings.
A parameter role makes a read-only value visible. A value with compatible
read and write operations is eligible even without the role. The editor
supports scalars and flat records of scalars. Field names, types, widths
and units must agree. Write limits apply to the whole proposed value.
Out-of-range observations remain visible.

[Session::write_checked](../crates/verlet-core/src/session.rs) reserves the
capability across session handles, including ordinary writes. A competing
write fails immediately with `write_busy`. The session reads the active value
afresh and compares the full baseline, including signed zero and untouched
fields. Only a matching baseline and a changed proposal can dispatch.
`write_checked_if` also checks caller authorization just before sending.
No owner lock spans a provider callback. The desktop runs the operation
off the UI thread.

The reservation orders cooperating host writers. A target can still change
between the read and the write, or change away and back. Atomic conflict
detection requires the target to check a revision at application time.

| Outcome | Evidence | Next action |
| --- | --- | --- |
| `pending` | Attempt in progress | Query status |
| `unchanged` | Active value already matches, no dispatch | No change needed |
| `conflict` | Fresh value differs from baseline, no dispatch | Review the active record |
| `not_sent` | Preflight failed or access was revoked | Check the reason |
| `rejected` | Target explicitly refused | Review the draft |
| `verified` | Acknowledged and equal readback | Compare the response |
| `applied` | Acknowledged, readback differs or failed | Inspect the observation or refresh |
| `unknown` | No definitive reply after dispatch | Read again before another deliberate edit |

The CLI returns failed attempts on stderr with exit code 1. MCP flags them
as tool errors. Acknowledged writes retain their success even if verification
fails. [Failure handling](failures.md) never retries or rolls back a write.
After an unknown outcome, a matching read tells you what is active now.
It cannot establish who changed it.

## How the mock works

The [controller](../crates/verlet-core/src/demo/tuning.rs) uses a first-order
plant with a 200 ms time constant and a 1 ms tick. It computes
`u = kp × error + integral`, clamps it to ±20 and integrates
`ki × error × dt` unless that would drive saturation further. Speed advances
by `(clamped_u − speed) × dt / 0.2`. A write finishes elapsed ticks with the
old pair. Each new trial resets speed and the integrator. Extra subscribers
and UI redraws cannot advance target time.

Each `motor.state` observation carries the evidence for its own tick on
the target clock.

| Field | Meaning |
| --- | --- |
| `trial` | Counter that rises by one at each reset |
| `trial_kp`, `trial_ki` | The pair that computed the trial's first tick |
| `gains_changed` | True from the first tick that another pair computed, until the reset |

The desktop reads which gains produced a trial from these fields. It keeps
no record of its own writes for this, so a write from the CLI, MCP or
another tab is attributed the same way. A sampler that runs behind a write
still sees the old pair's ticks as unchanged. Writing the first pair back
leaves the flag set. A write on the final tick changes no tick of that
trial. A write after the last 100 Hz sample of a trial leaves that trial's
samples clean, and the next trial reports the new pair as its own.

The regression test samples before each update for 1,500 ticks. With
`ki = 10`, increasing `kp` from 0.5 to 1.8 reduces overshoot from 15.32% to
0.46% and RMS tracking error from 2.59 to 1.89 rad/s in this model. Desktop
plots sample at 100 Hz and can miss peaks between observations. The strip
measures those 150 samples per trial. It reads 15.31% and 0.46%, with RMS
errors of 2.65 and 1.97 rad/s.

## Recording and firmware

[MCAP captures](recording.md#recorded-writes) include dispatched writes and
their outcomes. CLI replay shows those records without applying them. The host
records dispatch and reply times. Only a target can confirm the control tick
that used the new value.

The [firmware SDK](firmware-sdk.md#carry-requests-over-your-own-transport)
can validate one scalar write per control tick and return a revision and
tick. The SWD worker verifies the revision. The host journal records the
reply and readback without a target timestamp. A debugger RAM edit bypasses
firmware validation.

## Future work

- Compare live trials on real targets and expose comparisons to the CLI and MCP.
  Align on a target event with an exact timestamp. Keep several references
  and save them.
- Show write markers in desktop replay and distinguish confirmed application
  times from host observations.
- Connect the host to the firmware queue and support replacing both gains
  together at a single tick.
