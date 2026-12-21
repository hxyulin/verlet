# Parameter tuning

The **Tune** tab runs a writable PI speed controller locally. The original
**Demo** keeps its read-only gains and independent waveform. Both are
available with the `mock` feature.

```sh
cargo run --locked -p verlet-desktop --features mock
```

## Edit beside the plot

1. Choose **Tune**. The left browser opens **Parameters** at `motor.config`.
   The plots show measured speed and a 10 rad/s command. The simulated
   plant starts from rest every 1.5 seconds.
2. In **Draft**, change `kp` from 0.5 to 1.8. Leave `ki` at 10. Typing,
   pressing Enter, moving focus and undoing a text edit leave the controller
   alone. **Discard** resets the draft to the last observed value.
3. Choose **Apply**. Verlet sends one complete record. **Verified** means
   the target acknowledged it and a fresh read matched both gains. Watch
   the next complete step to see the change in overshoot.
4. **Restore previous** stages the entire configuration from before the
   last acknowledged write. Review both fields and choose **Apply** to send it.

Switch between **Signals** and **Parameters** without losing edits. Search by
capability ID, path or field. **Refresh** reads the whole active value.
Freezing the chart leaves the controller and parameter editor live. Replay
and offline tabs have no write destination. Saving a workspace saves layout,
not draft or active gains. Reopening, reconnecting and chart undo send no writes.

Tabs on one session share observations and the latest attempt. Each keeps
its own draft. If a sibling field changed, **Rebase** keeps your edits and
takes untouched values from the latest record. If both writers edited the
same field, choose **Keep draft** or **Use active** for it. Review the result
before applying. **Discard** accepts the whole active record.

## Shared desktop, CLI and MCP

**Workspace → Share all tabs locally** lets any application running as the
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

The regression test samples before each update for 1,500 ticks. With
`ki = 10`, increasing `kp` from 0.5 to 1.8 reduces overshoot from 15.32% to
0.46% and RMS tracking error from 2.59 to 1.89 rad/s in this model. Desktop
plots sample at 100 Hz and can miss peaks between observations.

## Recording and firmware

[MCAP captures](recording.md#recorded-writes) include dispatched writes and
their outcomes. CLI replay shows those records without applying them. The host
records dispatch and reply times. Only a target can confirm the control tick
that used the new value.

The [firmware SDK](firmware-sdk.md#accept-a-write-on-the-control-tick)
can validate one scalar write per control tick and return a revision and
tick. The queue runs in firmware memory. ELF symbols, published mirrors and
current MEM-AP bindings remain read-only.

## Future work

- Pin a complete reference trial, align another on the same target event
  and compare equal source-time windows. Exclude incomplete trials and
  windows spanning a gain change. Retain reference data independently of
  short-lived inspection captures.
- Show write markers in desktop replay and distinguish confirmed application
  times from host observations.
- Connect the host to the firmware queue and support replacing both gains
  together at a single tick.
