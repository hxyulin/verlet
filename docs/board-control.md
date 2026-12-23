# Board control

`verlet board` flashes, verifies, resets, halts and resumes one single-core
Cortex-M board over SWD. Each command takes the probe, does one operation
and releases it. None of them joins a live session.

With the `mock` feature, [try these tools on a simulated STM32H723VG](mock-profiles.md#try-board-tools-without-a-probe).

This code has been tested with simulated cores. Hardware validation is
still pending. For desktop use, see [Board tools](desktop.md#board-tools).

```sh
verlet probes
verlet board flash --chip STM32H723VG --elf firmware.elf --dry-run
verlet board flash --chip STM32H723VG --elf firmware.elf --probe <selector> --yes
verlet board verify --chip STM32H723VG --elf firmware.elf --probe <selector>
verlet board reset-halt --chip STM32H723VG --probe <selector> --yes
verlet board run --chip STM32H723VG --probe <selector> --yes
```

Name the chip exactly. Verlet cannot check that the connected board carries it.

## What each command does

| Command | Needs `--yes` | Attachment | Effect on the core |
| --- | --- | --- | --- |
| `flash --dry-run` | No | None | None. It opens no probe. |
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

## Who owns the probe

A board command fails with `probe_busy` while a session holds the probe.
Close the desktop tab, or run `verlet sessions` and `verlet detach <id>`.
Attach again afterwards, because the old firmware identity no longer applies.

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
`Board::flash` and `Board::control` take a `Confirmed` value. Create it only
after the user accepts `FlashPlan::warnings`, `FLASH_IMPACT` or
`Action::impact`. All calls that open a probe block the calling thread.

## Still open

- Test flash, halt and reset on hardware. Check that a core stays halted after
  the probe powers down its debug port.
- Connecting under reset is not supported. Firmware that sleeps deeply or
  disables SWD can prevent an attachment.
