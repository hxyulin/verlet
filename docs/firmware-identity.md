# Firmware identity and reset detection

For a [boot-checked SDK parameter](firmware-sdk.md#write-over-swd), Verlet
checks the running image and boot as well as the value and revision. A
reboot can restore the same gain and revision. An old edit must still fail.
Legacy SDK and manual sessions remain available without this handshake.

## What the user sees

Hover over **Build matched** beside the connected board to see the selected
ELF, expected and confirmed build IDs, boot ID and age of the last check.
A missing boot ID leaves the SWD parameters read-only. **Waiting for firmware**
means the probe has suspended reads and writes until the loop counter advances.
If the board reports the expected ID but the counter stays still, check for a
halted CPU or a stalled control loop. If Verlet cannot confirm the build,
check that the board is running and that you opened the ELF you flashed. After **Board restarted**,
reconnect and refresh the values. A wrong build requires selecting the
running image's ELF. Verlet never resends an old edit automatically.

Keep four identities separate.

| Evidence | Question it answers | Lifetime |
| --- | --- | --- |
| ELF SHA-256 | Which local file supplied these symbols and paths? | One exact artifact |
| Build ID | Did the running application publish the ID in this ELF? | One linked image, across boots and boards |
| Boot ID | Is the same instance of this firmware still running? | One boot |
| Session ID | Which owner and attachment can perform this operation? | One host attachment |

The probe selector identifies the interface. Two boards can run the same
build. Show the selected target and probe during [set review](parameter-sets.md#review-and-apply).
A build match cannot identify which robot owns a wheel calibration.

## Publish the running identity

The SDK supplies a linker script and initializer. The board supplies the boot ID.

1. Link the application with `--build-id=sha1`. Keep a single aligned
   `.note.gnu.build-id` in a flash load segment, outside the vector table.
   Leave `.verlet` non-loadable. Check the note's type, GNU owner, descriptor
   size and placement in the final ELF. A missing or conflicting note fails
   the identity-enabled build. Keep ordinary SDK builds working without it.
2. At startup, the SDK copies the five build ID words from the running
   image's linker note into a RAM block exported as `verlet.identity-v1`.
   Isolate any linker-symbol access in the SDK. The host only reads RAM.
   A flash comparison alone could select an inactive bootloader slot.
3. The board supplies a fresh, nonzero `u64` for each boot, from a board
   generator or persistent counter. The tunnel infantry chassis uses the DM-MC02
   boot ID generator. If unavailable, publish zero, allow observation and
   leave boot-checked writes disabled. Never substitute uptime or a UID.
4. Initialize the block and all parameter slots before publishing readiness
   with a release store. Advance the heartbeat once per control tick even
   with no watches or edits. An application without a control loop can
   advance it from a periodic task.

| Word in `verlet.identity-v1` | Value |
| --- | --- |
| 0 | Zero at reset, 1 during initialization, then the four bytes `VID1` |
| 1 | Wrapping `u32` heartbeat |
| 2–3 | Boot ID, low word first |
| 4–8 | 20 build ID bytes in ELF order |

Use nine aligned 32-bit words in probe-visible, non-cacheable RAM. Only
the heartbeat changes after startup. Publish the board's actual ID even
when it differs from the host's expectation. This detects accidental
mismatches. It cannot authenticate a board or detect every modified image.

The first profile costs 36 bytes of RAM for the block and 36 bytes for
the flash note before padding and code. An offline Arm motor fixture linked
with this option produced different build IDs when only a parameter unit
changed from `A` to `V`. The only other differing byte was the unit in
`.verlet`. Test this property for each supported linker and check that
conversion to the flash image preserves the note. The Fleet DM-MC02 release
image also passed the unit-change and binary conversion checks. Probe visibility on hardware still needs testing.

## Verify once per owner and recheck on use

`ElfIndex` supplies the expected build ID and validated RAM location.
An exported identity symbol opts the image in. Reject duplicate symbols,
bad alignment, wrong size, overlapping SDK storage or an invalid RAM extent.
Never scan RAM for a marker. Carry the expectation with the resolved
[probe layout](probe-rs.md) and with additions to an existing owner.

Before exposing ELF-derived routes, the owner reads two complete blocks.
Require the same ready marker, build ID and boot ID and a changing heartbeat.
Compare the pulse for inequality so wrap works. Allow up to one second
for the first live pair. Yield between observations. A frozen heartbeat
might mean a halted CPU or stale RAM. Neither establishes a match.
An ELF may locate the block at a different address after a rebuild. If
the old address yields no live evidence, report **Unavailable**. Only a
valid, live block with a different ID establishes **Wrong firmware**.

| Evidence | Action |
| --- | --- |
| Legacy ELF with no identity contract | Keep today's explicit, unverified debugging and individual v1 edits. Allow capture and comparison. |
| Expected identity missing, unstable, unreadable or stalled | Show checking or unavailable. Withhold the affected routes until verified. Never downgrade to legacy mode. |
| Live ID differs from the ELF | Return `artifact_mismatch`. Reject that image's bindings and keep independent runtime discovery available. |
| Matching live build, zero boot ID | Display **Build matched · boot unknown**. Allow reads only for the new protocol. |
| Matching live build and nonzero boot ID | Publish the verified identity to all handles. Allow the operations the live bindings expose. |
| Previously established boot or build changes | Retire the attachment, invalidate pending authorizations and end its streams. A new attachment gets a fresh session ID. |

A mismatched candidate added to an otherwise healthy session fails that
addition. It cannot replace the owner's identity. If the actual board
changes, retire all handles to that board, including manual reads. Each
session handle retains the terminal status. A manual-only owner
needs a fresh attachment to start using an identity-enabled ELF.

One shared check runs every 500 ms while attached, even when idle.
A missed check suspends transfers and reports gaps. The owner checks again
every 100 ms until the heartbeat advances.
On transport loss the [managed worker](runtime.md#recovering-a-managed-probe)
requires two fresh readings with the original build and nonzero boot ID.
A successful recovery reports a gap and requires a fresh parameter review.
Avoid a probe round trip per signal or per sample. A periodic check
leaves a detection window. Record the last confirmed time and mark the
interval since it as uncertain on loss. Do not claim a precise reset time.

## Bind the request to a boot

Keep the current `verlet.swd-v1` layout unchanged. Use a new `.verlet` row
version 3 with `"swd":"verlet.swd-v2"` and require `verlet.identity-v1`.
Give v2 a distinct `VSW2` ready marker and append two request words to the
[existing nine](../crates/verlet-firmware/src/swd.rs). The extra eight bytes
belong to the mailbox once per image. Never retry a v2 operation through v1.

- A checked parameter read returns the exact active value, slot revision,
  session, build and boot together. Read an idle mailbox and slot between
  consistent identity checks in one serialized worker operation. Compare
  the ready marker, build and boot on both sides. Reuse recent heartbeat
  evidence so each row need not wait for another tick. A pending
  request prevents issuing a new baseline. The desktop keeps this evidence
  behind its existing edit ID. Every client of the same owner sees the same
  invalidations.
- Immediately before staging, recheck the current identity, idle mailbox,
  key, bits and **original read revision**. Keeping the earlier revision catches
  a change away and back while an editor was open. Check before skipping
  a same-value write too. A standalone `--expect` supplies only value bits
  until its fresh read establishes a revision.
- Stage the expected boot ID, key, old bits, revision and replacement.
  Flush `SUBMIT` last. Firmware compares the request boot with its own
  nonzero boot before validating or installing anything. A stale boot gets
  a distinct rejection. A host-side check alone cannot cover a reset
  between staging and consumption.
- Validate the matching acknowledgement, boot, resulting revision and
  readback. If the boot changes before submission, cancel unsent work.
  Once submission may have happened, a missing or ambiguous reply means
  `unknown`. Preserve a confirmed acknowledgement if only readback failed.
  No retry, automatic rollback or success inferred from a later value.

A reset can still happen during an SWD transfer. Coordinate reflashing with
the owner and detach before changing images. The boot check protects the
firmware handler. It cannot make direct debugger stores transactional.

## Host evidence and verification

`Session::firmware_status()` reports health and the last confirmation time.
`Session::firmware_identity()` returns evidence only while matched. For an
edit, keep the snapshot from `Session::read_parameter` and pass it to
`Session::write_parameter_if`. A new attachment, changed revision or gap in
identity evidence invalidates the snapshot. A shared desktop snapshot exposes
the firmware status. CLI and MCAP origins carry the match state and the
confirmed boot as a decimal string, or null for a matched build with no
boot ID. Offline symbol inspection remains unverified.

The Arm fixture and simulated memory tests cover registration, a stopped
heartbeat, rollover, wrong images, reset during a write, stale revisions
and lost readback. For a physical check, disable CAN transmission and
compare matching and wrong builds on the DM-MC02. Reset during a staged
edit and measure gaps and control deadlines at 4 and 10 MHz where supported
and at a fallback speed. See the [H7 budgets](firmware.md#fleet-h7-acceptance-targets).
