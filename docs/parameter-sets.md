# Parameter sets

Capture active [tuning values](parameter-tuning.md), compare them with a
saved set and restore selected changes. Opening a file, capturing a
baseline and reviewing changes issue no writes. Only **Write to target**
sends them.

## The bench workflow

1. Choose **Sets** in Tuning, then **Capture baseline**. Name it, select
   parameters or groups, and choose **Capture**. Verlet reads fresh values
   through the shared session. Your drafts stay in the editor.
2. Choose **Save as** to write a new file. A partial read leaves the old
   baseline intact. You can save the successful rows separately.
3. After tuning, choose **Read active** to compare the baseline with the
   running target. Switch between **Changed** and **All**. Expand a row
   to see each field, unit and bound. A comparison is a snapshot. Choose
   **Read active** again for fresh values.
4. Choose **Open set** to use a saved file or **Baseline** to return to
   the capture. **Compare file** opens a second file without reading the
   target. Choose **+ → Open file…** to inspect a set offline,
   even on a live tab. **+ → Compare parameter sets…** returns to the offline
   comparison.
5. Choose **Review set** for an open file or **Restore baseline** for
   the capture. Check the target and the fresh active values. Select the
   rows to change and choose **Write … changes to target**. You can leave blocked rows out.
6. Inspect each result. **Last apply** reopens the latest report in that
   tab. **Undo last apply** starts a fresh review of verified changes.
   Select the values to restore and write again.

Several drafts in Tuning go through the same review. Choose **Review** below
the parameter list. The changed rows start selected.

## File format

Use `*.verlet-params.toml`, version 1. See the
[chassis example](examples/chassis.verlet-params.toml). The workspace and
set formats evolve independently. No workspace version change is needed.

- Require `version`, a nonempty `name` and an ordered `parameters` array.
  Use the exact capability `id`. Capture in ID order for clean diffs.
  Preserve file order when editing and applying. Duplicate IDs are errors.
- An optional `[source]` records `target` as a display hint, the original
  `elf_sha256` and the confirmed `build_id` when available. Encode IDs in
  lowercase hex. Omit unknown values. Never put an unverified local build ID
  in the confirmed field. No boot IDs, revisions, addresses, probe serials,
  edit tokens, scripts or paths belong in the file.
- A scalar entry has `type`, optional `unit` and `value`. Omitted unit means
  unitless. Parse strings with the [declared scalar type](types.md).
  Write round-tripping decimal strings, including `"-0"`, exact wide integers
  and `"true"` or `"false"`. Reject NaN, infinity, overflow and coercion.
- Captures include the original write bounds when known. Use both `min`
  and `max` for an inclusive range or `choices` for a pair. Encode each as
  typed text. These fields support comparison only. Validate the metadata
  itself but allow an observed value outside the saved limits. The live
  descriptor and firmware always decide what can be written.
- A record entry has an `id` and `fields` instead of scalar attributes.
  Each field has a unique `name` and the same scalar format. Require the
  complete flat record. Compare fields by name. Applying a record
  replaces every field in that record.
- Start with 64 KiB per file and 128 capabilities, sufficient for Fleet's
  20 parameters. Reject unknown versions, unknown fields, mixed forms,
  empty sets and malformed values before replacing the open document.
  Reuse [workspace save and recovery](workspaces.md#saving-and-recovery).
  Preserve unresolved entries on save. Never save partial capture results
  as a complete baseline. Offer **Save successful rows** with the count.

For the mock PI controller both gains belong to a single `motor.config` write.

```toml
version = 1
name = "PI step response"

[[parameters]]
id = "motor.config"
fields = [
  { name = "kp", type = "f32", value = "1.8", min = "0", max = "100" },
  { name = "ki", type = "f32", value = "8", min = "0", max = "10" },
]
```

## Review and apply

Click a parameter name to compare its fields under **Active** and **New**.
Drag a column divider in the header to make room for long values or limits.

Every review starts with nothing selected. **Select compatible** adds
matching rows visible under the current search and keeps your manual
choices. If a search hides selected rows, clear the search to review them
before applying. **Clear** removes all selections.

The [identity check](firmware-identity.md#verify-once-per-owner-and-recheck-on-use)
compares the live application with the selected ELF. The set's source describes
where the values came from. These are independent comparisons.

| Situation | Review behavior |
| --- | --- |
| Same confirmed build | Offer **Select compatible** for changed rows. Always show the current target. Identical builds can run on different robots. |
| Different or missing source build, changed bounds or changed target hint | Show the difference. Leave affected rows out of bulk selection until explicitly reviewed. |
| Same ID, exact field names, types, widths and units, accepted by live write descriptor | Allow selection. Compare floats by bits including signed zero. |
| Missing ID, unreadable, read-only, incompatible schema, unit change or value outside live limits | Keep visible with a reason. No clamping, unit conversion, fuzzy name matching or writable fallback. |
| Direct `debug-ram` route | Exclude from sets. Keep the existing explicit one-at-a-time debugger editor. |
| Legacy SWD without boot evidence | Allow capture and diff. Offer staging into the existing individual editor. Reserve multi-parameter Apply for boot-checked hardware and the in-process mock. |
| Live build mismatch, restart, pending mailbox or unresolved write | Block a new Apply. Resolve the attachment or pending outcome and read again. |
| Offline or replay | Compare saved sets without target access. Never issue a live edit from replay data. |

The mock has no build ID. Select its changes individually and send them
together. A mock compares exact values and cannot detect a change away
and back. Boot-checked SDK parameters also compare the slot revision.

### One application attempt

1. Freeze an ordered plan for the chosen entries. For each entry retain
   the resolved ID, read and write descriptors, binding, exact observed
   value and original revision when supported. Bind the plan to the current
   tab, session, build and boot. Keep this evidence in memory.
2. Before the first write, recheck every selected entry against that plan
   using fresh observations. If one baseline changed or any row is blocked,
   send nothing. The report shows any conflicting observations. Start
   another review to accept the new baseline.
3. Submit one checked replacement at a time in displayed file order.
   Recheck authority, identity, revision and value at dispatch through the
   same owner and per-capability reservation as a single edit. Let polls
   run between requests. Another client may still edit a later row. Each
   dispatch must detect that conflict. Keep a single attempt per plan.
4. Continue only after `verified` or an unchanged row with matching
   evidence. Stop on cancellation, conflict, refusal, lost access, changed
   identity, failed verification or unknown outcome. Mark remaining rows
   **Not sent**. Cancellation cannot recall an in-flight submission.
   Preserve the [individual outcomes](parameter-tuning.md#what-can-be-edited)
   and journal each dispatched write once.
5. Show results per row and retain the original and confirmed new values.
   A timeout may still apply later. Never resend, continue or roll back
   automatically. After a fresh read, **Review remaining** creates another
   plan. A matching later value cannot turn an unknown attempt into a
   verified one.

For example, if gain 1 verifies and gain 2 times out, gain 3 stays **Not
sent**. **Undo last apply** can offer gain 1 only after the mailbox settles.
Compare its current value and revision against the verified post-write
state and require the same session and boot. A later change is a conflict.
After a reset, compare a saved baseline in a new review instead.

**Sequential writes can span control ticks.** **Cancel remaining** stops
unsent writes. When a controller requires a simultaneous gain
change, expose a single record write or wait for an explicit firmware
group operation. A set never implies atomic commit.

## CLI and MCP

Turn on [local sharing](desktop-ipc.md#share-the-desktop), select the
live tab, close any dialogs and use the tab's `share_id` as `TAB`.
The CLI reads the file locally and sends its typed values. MCP accepts the
same document as JSON. The desktop never opens a path supplied by a client.

```sh
verlet desktop parameter-set preview "$TAB" chassis.verlet-params.toml --json
# Review the target, active values and bounds. Use parameter.plan_id as PLAN.
verlet desktop parameter-set apply "$TAB" "$PLAN" --id tuning.drive.kp --id tuning.drive.limit --json
verlet desktop parameter-set status "$TAB" "$PLAN" --json
```

Choose only IDs whose `blocked` field is null. The order in the set determines
write order. Apply returns promptly. A successful submission means the desktop
accepted the work. Wait for `parameter.rows` to contain the final results.
To stop unsent writes, run `verlet desktop parameter-set cancel "$TAB" "$PLAN"`.
A stopped attempt returns the report on stderr with a nonzero exit code.
MCP marks that report as an error and keeps the per-row outcomes.

There are two ways to start a restore. Both create a **new preview**.

```sh
# Return to the baseline captured in this tab.
verlet desktop parameter-set restore "$TAB" --json
# Or undo just the verified changes from one remote attempt.
verlet desktop parameter-set restore "$TAB" --attempt "$PLAN" --json
```

Inspect the returned values and use the new plan ID with `apply` and
explicit `--id` choices. To restore a saved file, use `preview` with that file.

For example, in the PI tuning demo call `desktop_preview_parameter_set`
with the following arguments. Substitute the current share ID.

```json
{
  "share_id": "12b0687d-e5b5-41bb-880f-b5daf4353169",
  "set": {
    "version": 1, "name": "PI",
    "parameters": [{
      "id": "motor.config",
      "fields": [
        {"name": "kp", "type": "f32", "value": "1.8"},
        {"name": "ki", "type": "f32", "value": "8"}
      ]
    }]
  }
}
```

After review, call `desktop_apply_parameter_set` with the same `share_id`,
the returned `plan_id` and `"ids": ["motor.config"]`. Use the plan ID as
`attempt_id` for `desktop_parameter_set_status`, `desktop_cancel_parameter_set`
or `desktop_restore_parameter_set`. Omit `attempt_id` on Restore to preview
the tab baseline.

### Lost replies and limits

- After a lost Apply reply, check status with the original plan ID.
  Repeating Apply with the same plan and selection returns its status.
  A different selection needs a new preview. Never assume a timeout
  means the target rejected a write.
- The desktop keeps up to 16 remote plans and attempts. Plans expire after
  two minutes. Running attempts stay available, then expire two minutes
  after completion. Each ID belongs to one tab and sharing interval.
- Switching tabs or opening a blocking dialog stops remaining writes.
  Ending sharing revokes all IDs. A dispatched write can still finish.
- The [IPC limits](desktop-ipc.md) include a 16 KiB request limit after
  JSON encoding. Split large files into smaller sets or use the desktop.
  The desktop checks each set separately.

## Acceptance checks

Round-trip all supported scalar widths, signed zero and a flat record.
Test reordered fields, new units, tighter bounds, rejected sign zero,
missing routes and legacy files. Verify that opening, capturing, comparing
and cancelling before dispatch issue no stores. Inject a changed baseline
before preflight and between rows, a reset with identical defaults, a lost
reply and another tab's edit before undo. Check that plots stay live and
the recording agrees with every dispatched result.
