# Parameter sets

Capture active [tuning values](parameter-tuning.md), compare them with a
saved set and restore selected changes. Opening a file, capturing a
baseline and reviewing changes issue no writes. Only **Apply** sends them.

## The bench workflow

1. In **Parameters → Sets**, choose **Capture baseline**. Name it, select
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
   target. With no live tab, choose **Parameter sets** in the top bar
   to compare two files offline.
5. Choose **Review set** for an open file or **Restore baseline** for
   the capture. Check the target and the fresh active values. Select the
   rows to change and choose **Apply**. You can leave blocked rows out.
6. Inspect each result. **Last apply** reopens the latest report in that
   tab. **Undo last apply** starts a fresh review of verified changes.
   Select the values to restore and choose **Apply** again.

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
  complete flat record. Compare fields by name. Changing one field in the
  review proposes one complete record, using the reviewed active values
  for any fields the user leaves out.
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

## Ownership and delivery

- Keep parsing and file I/O in the desktop first. Keep comparison and
  execution independent of RXUI. The session owner supplies identity,
  checked observations, reservations and the write journal. The target
  needs no file parser, preset storage or additional queue.
- Bulk Apply and Restore run in the desktop with the mock and boot-checked
  SDK. CLI and MCP clients can still apply individual edits.
- Later, expose preview, apply, cancel and status through the same
  [sharing switch](desktop-ipc.md#share-the-desktop). Send typed values,
  never a server-side file path. Scope a short-lived plan ID to the tab,
  sharing interval and exact reviewed payload. Return an attempt ID
  promptly. Repeating it retrieves status. Revoke unsent work when sharing
  ends. Bound requests by the existing IPC limits and reject oversize input
  before dispatch. No per-request prompts.
- Keep automatic application on connect, persistent target storage, code
  generation and atomic cross-capability writes out of v1.

## Acceptance checks

Round-trip all supported scalar widths, signed zero and a flat record.
Test reordered fields, new units, tighter bounds, rejected sign zero,
missing routes and legacy files. Verify that opening, capturing, comparing
and cancelling before dispatch issue no stores. Inject a changed baseline
before preflight and between rows, a reset with identical defaults, a lost
reply and another tab's edit before undo. Check that plots stay live and
the recording agrees with every dispatched result.
