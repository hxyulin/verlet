# Board control

`verlet board` flashes, verifies, resets, halts and resumes one single-core
Cortex-M board over SWD. Each command takes a free probe, does one operation
and releases it. With `--session` it uses the probe of a
[live session](#use-a-live-session) instead.

With the `mock` feature, [try these tools on a simulated STM32H723VG](mock-profiles.md#try-board-tools-without-a-probe).

This code has been tested with simulated cores. Hardware validation is
still pending. For desktop use, see [Board tools](desktop.md#board-tools).

```sh
verlet probes
verlet board flash --chip STM32H723VG --elf firmware.elf --dry-run
verlet board id --chip STM32H723VG --probe <selector>
verlet board flash --chip STM32H723VG --elf firmware.elf --probe <selector> --board-id <id> --yes
verlet board verify --chip STM32H723VG --elf firmware.elf --probe <selector>
verlet board reset-halt --chip STM32H723VG --probe <selector> --yes
verlet board run --chip STM32H723VG --probe <selector> --yes
```

Name the chip exactly. Verlet cannot check that the connected board carries it.

## Name the board

A probe selector names a debugger, not the board behind it. The installed
firmware does not name a board either. A mismatch with your ELF can mean an old
build on the right board, or any build on the wrong one.

`verlet board id` prints the 96-bit ID that ST programs into each STM32. It
reads over MEM-AP while the firmware runs. Note the ID once, while you know
which board is connected. Then pass it to `board flash --board-id`. Verlet reads
the ID again before the first erase and flashes only that board.

| Result | Meaning |
| --- | --- |
| `"board_check": "matched"` | The flash reached the board that you named |
| `"board_check": "not_requested"` | You passed no `--board-id`. This is the way to flash a board for the first time. |
| `wrong_board` | Another board is connected. The message names both. |
| `board_unidentified` | The chip has no factory ID that Verlet can read |
| `probe_error` | The read failed, so nothing is known about the board |

The last three erase nothing and leave a live session open. Verlet
reads most STM32 families, but not L0, L1 or WB0. A wrong `--chip`
reads the wrong address. It then gives one of these errors or an ID that
matches no board. This feature has been tested on simulated boards only.

## What each command does

| Command | Needs `--yes` | Attachment | Effect on the core |
| --- | --- | --- | --- |
| `flash --dry-run` | No | None | None. It opens no probe. |
| `id` | No | MEM-AP | None. The firmware keeps running. |
| `verify` | No | MEM-AP | None. The firmware keeps running. |
| `flash` | Yes | Debug session, then MEM-AP | Halts, resets, clears breakpoints, overwrites RAM, then runs the new firmware |
| `flash --halt` | Yes | Debug session, then MEM-AP | The same, but stops at the reset vector |
| `reset` | Yes | MEM-AP | Restarts the firmware |
| `reset-halt` | Yes | MEM-AP | Stops before the first instruction |
| `run` | Yes | MEM-AP | Resumes a halted core. Leaves a running one alone. |

Without `--yes`, `flash` prints its plan and the others print their effect.
They then exit with `confirmation_required` and send nothing to the board.

`reset-halt` stops every control loop until the next `run` or `reset`.
A watchdog can still restart the chip. `reset` and `run` disable the
breakpoint unit and halting debug. A leftover comparator would otherwise
raise a fault with no debugger attached.

Add `--json` for structured output. Addresses are hexadecimal strings.

## Review a flash plan

A [firmware build](firmware-builds.md) and the flash plan both report the
SHA-256 of the complete ELF. Pass the reviewed digest as `--sha256 HEX`
to `board flash` and `board verify` to reject a file replaced between
commands. A mismatch returns `image_mismatch` before any write or verify.
The plan owns the bytes used for the operation.

The plan lists every byte range to write and every sector to erase.
Flashing erases only those sectors and never the whole chip. probe-rs gets no
permission for unlock sequences that erase the chip.

Erasing works on whole sectors, which are 128 KiB on an STM32H723. The plan
counts the bytes in those sectors that the image does not cover. Settings
stored there are lost.

The plan also reports what happens to the boot address.

- **Replaced** means the image writes the boot address. A bootloader there is lost.
- **Kept** means the existing code runs first after reset. A bootloader must
  hand over to the new image.
- **Unknown** means the chip description does not identify the boot region.

Verlet refuses an image that would erase the boot sector without writing its
start. It also refuses data outside flash, including images that load into RAM.
It accepts Arm ELF files only.

The sector choice repeats the rule in the pinned probe-rs. A
[test](../crates/verlet-core/src/probe/board/tests.rs) compares both on three chips.

## If flashing fails

Ctrl-C does not interrupt a flash. Do not kill the process or unplug the probe.

The normal probe-rs shutdown can release the core. A
[wrapper](../crates/verlet-core/src/probe/board/hold.rs) keeps it halted
while Verlet reopens the probe for the final reset. A failed write or
lost connection can leave the core in an unknown state. Check the reported
result before trying to run the board.

| Code | Meaning |
| --- | --- |
| `probe_busy` | Another owner holds the probe. Nothing was sent. |
| `invalid_image`, `unsupported_chip` | Rejected before opening the probe |
| `probe_error` | The probe or target did not respond. Flash is unchanged. |
| `flash_failed` | An erase, write or verify step failed. The message says whether the core is halted. |
| `verify_mismatch` | Names the first address that differs |
| `core_state` | The request was sent, but the core did not reach the requested state |
| `flashed_not_started` | Flash is verified, but the final reset failed |

## Use a live session

```sh
session=$(verlet attach --chip STM32H723VG --elf firmware.elf --probe <selector>)
verlet board verify --session "$session" --elf firmware.elf
verlet board reset-halt --session "$session" --yes
verlet board run --session "$session" --yes
verlet board flash --session "$session" --elf next.elf --yes
```

The session fixes the chip, the probe and its speed, so `--session` takes only
`--elf` beside it. The daemon keeps the probe for the whole operation.

A new boot invalidates what a session knows about its firmware. On a physical
board these operations therefore close the session for every client:

- `flash`, with or without `--halt`
- `reset`
- `run` after `reset-halt`

The command returns after the probe is free. Attach again and discover the
catalog afresh. `reset-halt` leaves the session open, and so does `run` on a
core that stopped for any other reason.
A simulated board does the same work in place and keeps its session.

Flash checks the image, the chip, the reviewed sectors and access before it
closes the session. A refusal leaves the session open. Once the erase has
started, the daemon finishes the flash even if the command goes away.

| Code | Meaning |
| --- | --- |
| `permission_denied` | Only a client that can detach the session can change its board: the one that attached it, one that presented its token, or any client for a kept session |
| `recording_active` | A recording of this session is running. Stop it before `flash`, `reset`, `reset-halt` or a `run` that starts a new boot. |
| `busy` | Another client is changing this board |
| `outcome_unknown` | The connection to the daemon broke after the request was sent. Check the board before you retry. |
| `unsupported_target` | The session has no board tools, as with a serial port |
| `unsupported_request` | The running daemon predates these tools |

## Who owns the probe

A board command without `--session` fails with `probe_busy` while a session
holds the probe. Name that session, or close the desktop tab or run
`verlet detach <id>`. Attach again after a flash, because the old firmware
identity no longer applies.

Every Verlet process of one user shares a lock file per probe in
`~/.local/state/verlet/probes`, or `%LOCALAPPDATA%\Verlet\probes` on Windows.
The operating system releases the lock if the process dies. The files stay
behind and are harmless. Do not delete one while Verlet runs. Attaching fails
if Verlet cannot create the lock.

The lock does not cover other users, other debuggers, or a Verlet process
older than this feature. Two probes wired to one board have separate locks.

## Rust API

[`verlet_core::probe::board`](../crates/verlet-core/src/probe/board.rs) has the
same operations. `Board::plan` works offline and returns a `FlashPlan` that owns
the image bytes, so a rebuild cannot change what the user reviewed.
`FlashPlan::for_board` limits a plan to the board that `Board::identify` returned.
`Board::flash` and `Board::control` take a `Confirmed` value. Create it only
after the user accepts `FlashPlan::warnings`, `FLASH_IMPACT` or
`Action::impact`. All calls that open a probe block the calling thread.

`Session::board` returns the tools of a live session as a
[`LiveBoard`](../crates/verlet-core/src/probe/live.rs). It has `verify`,
`control` and `flash`, and the reads of [debug inspection](debug-inspection.md).
Ask `ends_session` before a reset or run. A `BoardChange` says whether the
session has ended. `verlet_daemon::Session::board` gives the same methods for a
shared session. Its `plan` asks the daemon to plan an ELF, for a client without
the probe driver.

## Hardware testing backlog

Use a bare DM-MC02 or OmniCtrl2 Pro with a known test image and its ELF.
Record the chip, probe, SWD speed and firmware revision for each run.

- Join a desktop session from the CLI. Read memory and faults while watching
  a counter. Check that both clients share one probe.
- Record a fault report and a halted core with a backtrace. Check that the
  counter resumes. Replay the MCAP in the desktop and CLI without the ELF.
  Confirm that reset and flash are blocked during recording.
- Try reset-halt, inspect the core and run. Separately check that a halted
  core stays halted after the probe powers down its debug port.
- Read `board id` on two boards of one type through one probe. Check that the
  IDs differ, survive a power cycle and match another tool. Flash with the ID
  of the other board and check that nothing is erased.
- Review and cancel a flash, then program and verify the test image. Check
  that the owning desktop reconnects after flash and reset, restores matching
  watches with fresh history and requires new write authorization. Check that
  joined clients see the old session end.

Connecting under reset is not supported. Firmware that sleeps deeply or
disables SWD can prevent an attachment.
