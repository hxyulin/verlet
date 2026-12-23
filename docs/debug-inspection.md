# Inspect registers, memory, faults and call stacks

`verlet inspect` reads the state of one Cortex-M core through a free probe, or
through the probe of a [live session](#use-a-live-session).
It works with any firmware for a [supported chip](probe-rs.md#opening-a-live-watch).
It has no breakpoints, stepping or memory writes.

With the `mock` feature, [try these tools on a simulated STM32H723VG](mock-profiles.md#try-board-tools-without-a-probe).

We tested this feature against a simulated core and a small Arm ELF. We have
not yet run it on a board.

```sh
verlet inspect memory 0x24000000 128 --chip STM32H723VG --probe <selector>
verlet inspect register GPIOA.MODER --chip STM32H723VG --probe <selector>
verlet inspect fault --chip STM32H723VG --probe <selector>
verlet inspect core --halt --chip STM32H723VG --probe <selector>
verlet inspect backtrace --halt --elf app.elf --chip STM32H723VG --probe <selector>
```

Each command also takes `--speed-khz` and `--json`.

## What each command does to the board

| Command | Halts the core | Debug register writes | Other effects |
| --- | --- | --- | --- |
| `memory` | Never | None | None on RAM or flash contents |
| `register` | Never | None | The peripheral sees a read |
| `fault` | Never | None | None |
| `core` | Only with `--halt` | DHCSR and DCRSR | Reading DHCSR clears its sticky reset and retire bits |
| `backtrace` | Only with `--halt` | DHCSR and DCRSR | As for `core` |

No command writes RAM, flash or a peripheral. Attaching powers up the debug
port and detaching powers it down, as every Verlet probe command does.

### Halting

`core` and `backtrace` need a stopped core. Without `--halt` they return
`halt_required` if the core is running, before any write. With `--halt`, Verlet:

1. Reads DHCSR. If the core is already stopped, Verlet copies its state and
   leaves it stopped.
2. Requests a halt and waits up to 100 ms.
3. Copies the registers, the fault status and the top of each stack.
4. Resumes the core, then restores `C_DEBUGEN` if it was off.

Unwinding and printing happen after the core runs again. The output gives the
time from the halt request to the resume.

**A halt stops your control loop but not the hardware.** Timers and PWM outputs
hold their last setting. A watchdog can reset the board. A halt can also wake
a core from WFI. Use `--halt` only while the mechanism is safe without control.

A failed copy still resumes the core, through a newly opened memory port. A
halt that times out is withdrawn. Ctrl-C waits for the capture to finish.
Verlet cannot resume the core after an unplugged probe, a lost link or
`kill -9`. If it notices, it returns `core_not_released`. Assume that the core
is still halted and reset the board.

If a breakpoint stops the core just as Verlet requests a halt, the core stays
stopped and the output reports `debug_event`. Verlet can only see this if another
debugger had enabled halting debug, and it misses an event of a kind that
DFSR had already recorded. A halt leaves the `HALTED` bit set in DFSR.

### Why `--attach debug` is rejected

These commands always use the [MEM-AP](probe-rs.md#why-the-attachment-matters).
A standard probe-rs 0.32.0 session would damage the state being inspected:

- Attaching and detaching clear every hardware breakpoint.
- Checking a halted core's status clears DFSR, which records why it stopped.
- The default Cortex-M detach sequence clears `C_DEBUGEN`, which lets a stopped
  core run. The STM32 sequences replace that step.

Chips that need a full debug session to reach their memory are unsupported.

### Use a live session

```sh
verlet inspect fault --session "$session"
verlet inspect backtrace --session "$session" --elf app.elf --halt
```

The session fixes the chip and the probe, so `--session` takes only `--elf`
beside it. Watches and other clients stay connected. A long memory read takes
several turns, and watches sample between them. A halt pauses the firmware for
all of them. Every client that can open the session can inspect it. `--halt`
stays the consent for each capture.

Inspection still works while the core is halted or while the session cannot
confirm the firmware's identity.

The ELF stays in the command. The daemon receives only the finished trace.
Each fault, core and backtrace result goes to the session's
[recordings](recording.md) once, without stack contents. Memory and register
reads are not recorded.

Without `--session`, an inspection takes the probe exclusively. It returns
`probe_busy` if a session or another Verlet process holds it.

## Memory

`verlet inspect memory ADDRESS [LENGTH]` copies up to 65,536 bytes, 64 by
default. The range must lie inside one RAM or flash region of the chip.
Peripheral addresses are rejected here, because reading them can have effects.

The core keeps running, so a value longer than one word can be torn.

## Peripheral registers

`verlet inspect register PERIPHERAL.REGISTER` reads one register at its exact
width and splits it into fields. Repeated registers need an index, such as
`GPIOA.AFR[1]` or `DMA1.ST[2].CR`. Use [`verlet peripherals`](stm32.md) to find
names. This needs a built-in chip description, currently STM32H723VG only.

The chip description does not record read effects. Reading a data register
can take a byte that the firmware was waiting for, and reading some status
registers clears flags. Check the reference manual first. A peripheral
without a clock can return zero or a bus error.

## Faults

`verlet inspect fault` decodes CFSR and HFSR and names the exception in progress.
It shows MMFAR or BFAR only while the matching valid bit is set.

The status bits are sticky. They can describe a fault that the firmware already
handled, or several faults at once. If `fault` reports `Handling HardFault`, the
bits describe the current problem. Otherwise treat them as history.

Armv6-M and Cortex-M23 cores have no registers that explain a HardFault. On
those cores use a backtrace. Verlet does not read the SecureFault registers of
Armv8-M.

To debug firmware stuck in a fault handler, run `inspect backtrace --halt`. The
trace crosses the exception to the instruction that faulted.

## Stack traces

`verlet inspect backtrace --elf FILE` needs the ELF of the running build. Before
halting, Verlet compares 16 samples from each read-only segment with the
target's flash. A difference returns `artifact_mismatch` and never halts the
core. Matching samples do not prove that the rest agrees. Code outside internal
flash cannot be compared, and the output says so.

The trace uses `.debug_frame`. It recovers inlined functions and source lines
from DWARF, and names from the symbol table otherwise. Keep debug information
in release builds, with `debug = 2` in the Cargo profile. It stays in the ELF
and takes no flash.

Verlet stops at the first caller it cannot prove. It never scans the stack for
likely addresses. The last line says whether the trace is complete, or why not:

| Code | Meaning |
| --- | --- |
| `outermost` | Reached the entry point or LR's reset value. The trace is complete |
| `no_frame_info` | No `.debug_frame` entry, as with most assembly and precompiled libraries |
| `outside_code` | The address is not code in this ELF, such as a jump through a bad pointer or a ROM function |
| `stack_not_captured` | The frame lies beyond the copied bytes. Raise `--stack-bytes`, or suspect a bad stack pointer |
| `no_return_address` | The function did not save its return address. This is normal for functions that never return |
| `bad_return_address` | The saved value is not Thumb code or a supported EXC_RETURN. Suspect stack corruption |
| `unsupported_rule`, `stuck`, `limit` | An unusual frame rule, no progress, or 128 frames |

When there is no frame information, LR can still suggest one caller. That frame
is marked `unproven, from LR only` and ends the trace.

### What a trace can get wrong

- **Function epilogues.** Compilers often describe the stack for the function
  body only. A halt between the last `pop` and the return can give a wrong
  caller or end the trace early.
- **Damaged stacks.** A corrupted stack can still hold a valid return address.
- **Failed exception entry.** With `STKERR`, `MSTKERR` or `STKOF` set, the core
  did not save the interrupted registers properly.
- **Imprecise bus faults.** With `IMPRECISERR` set, the faulting store happened
  before the instruction shown.
- **Optimized code.** Tail calls leave no frame, and identical functions can be
  merged under one name.

Verlet shows only the current stack of an RTOS, not its other tasks. An Embassy
trace shows the executor and the task being polled, not the chain of waiting
futures. Traces that cross between the Secure and Nonsecure state of Armv8-M
stop at the crossing. Verlet does not read floating-point registers or
`.ARM.exidx` tables, and it shows no local variables.

## JSON

Addresses and register values are hexadecimal strings. Errors go to stderr as
`{"code", "message"}`.

| Command | Fields |
| --- | --- |
| `memory` | `address`, `length`, `bytes` as a hexadecimal string |
| `register` | `register`, `address`, `value`, `fields[]` with `name`, `ranges`, `value`, `variant` |
| `fault` | `active`, `detailed`, `causes[]`, `memory_address`, `bus_address`, `registers[]` |
| `core` | `core`, `registers`, `faults` |
| `backtrace` | `core`, `registers`, `faults`, `elf.compared_bytes`, `frames[]`, `clipped`, `end` |

`core.state` is `resumed`, `already_halted` or `debug_event`. `core.halted_us` is
the length of the halt, or null. A frame's `via` is `current`, `call`,
`exception` or `guess`. `end.complete` is true only for `outermost`. `clipped` is
true if long names or inlined functions were cut. Results from a simulated
board have `mock` set to true.

## Rust API

[`verlet_core::probe::inspection`](../crates/verlet-core/src/probe/inspection.rs)
offers the same operations. `Inspector` calls block, so run them on a worker
thread. Backtraces also need the `elf` feature.

```rust,no_run
use verlet_core::probe::{ProbeSelector, SwdSpeed};
use verlet_core::probe::inspection::{DEFAULT_STACK_BYTES, DebugImage, Halt, Inspector};

fn trace(probe: &ProbeSelector, elf: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let image = DebugImage::from_bytes(elf)?;
    let mut inspector = Inspector::attach(probe, "STM32H723VG", SwdSpeed::Auto)?;
    inspector.check_image(&image)?;
    let snapshot = inspector.capture(Halt::Allow, DEFAULT_STACK_BYTES)?;
    drop(inspector);
    println!("{:#?}", image.backtrace(&snapshot));
    Ok(())
}
```

On a live session, `Session::board` returns a
[`LiveBoard`](../crates/verlet-core/src/probe/live.rs) with `read_memory`,
`read_register`, `faults`, `capture` and `backtrace`. The last three return the
`Diagnostic` that the session also publishes to its journals.

Show `Error::NotReleased` prominently. It is the only result after which the core
may be halted without the user having asked for that.

## Tests

The tests need no board and enumerate no probes.

```sh
cargo test -p verlet-core --features probe-rs-batch,elf --lib probe::inspection
cargo test -p verlet-core --features probe-rs-batch,elf,mock --lib probe::live
cargo test -p verlet-daemon --features mock --test daemon board::
cargo test -p verlet-chip
cargo test -p verlet-cli --lib inspect::
cargo test -p verlet-cli --test inspect
```

The [unwind fixture](../crates/verlet-core/tests/fixtures/elf/unwind/unwind.c)
is real Thumb code. The simulated core checks consent, the exact debug writes,
stopped cores, failed transfers, panics and disconnection.

Check these on a board with outputs disabled before relying on `--halt`:

- The core resumes and a heartbeat continues after repeated captures.
- A core halted by another debugger stays halted after Verlet detaches and
  powers down the debug port.
- The halt time at each SWD speed, and the behavior during WFI.
- A trace from a deliberate HardFault, with and without the FPU active.
