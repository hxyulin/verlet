# Mock profiles

A mock profile is a TOML file that describes a virtual target: its signals,
parameters and streams, and optionally the chip it stands for. The CLI,
`verletd` and the desktop load the same file. A profile needs a build with
the `mock` feature.

```sh
cargo run --features mock -- --mock-profile docs/examples/mock/h723.toml capabilities --check
cargo run --features mock -- --mock-profile docs/examples/mock/h723.toml watch motor.speed --rate 100 --count 5
cargo run --features mock -- --mock-profile docs/examples/mock/h723.toml peripherals USART1
cargo run --features mock -- --mock-profile docs/examples/mock/rig.toml read pack.status
```

- [h723.toml](examples/mock/h723.toml) stands for an STM32H723VG whose
  USART1 declares its error counters.
- [rig.toml](examples/mock/rig.toml) names no chip. It has records, arrays,
  64-bit integers, two subscriptions on one signal and a sensor that drops out.

`--mock-profile` works with `targets`, `capabilities`, `read`, `watch`,
`record`, `peripherals` and `attach`. It replaces `--mock`, which still
selects the built-in demos. In the desktop, choose **+ → Mock profile…**.
**Open…** treats a TOML file as a workspace, so it does not load profiles.

## Try board tools without a probe

Build with the `mock` feature. Open **+ → Mock board** in the desktop,
or choose **Mock board** in the empty window. This opens the tools without
scanning USB. **Connect → Board tools → Mock board** also opens a fresh
simulation and discards the previous probe selection.

The STM32H723VG starts in a HardFault handler. Choose **Backtrace → Review →
Backtrace** to follow the saved exception frame to a division by zero in
`unwind.c`. **Read memory** starts at the stack pointer. **Read register**
starts at `USART1.CR1`. Unspecified RAM and peripheral registers read as zero.
The board models flash and debug registers. It does not execute instructions
or model peripheral side effects.

Use **Back** to keep the same board between actions. **Reset & halt** clears
the fault and stops at the reset vector. **Run** releases the core. **Open
ELF** selects another build for comparison or programming. Flashing erases
the planned sectors in memory. **Reload fault** restores the bundled image
and fault. Closing the dialog discards the board.

Each CLI command starts with a fresh copy. A profile with
`target.chip = "STM32H723VG"` can replace `--mock` here. The profile selects
the chip only. Its signal generators do not populate debug memory.
Do not pass a probe or SWD options. JSON results include `"mock": true`.
An [attached profile](#use-a-board-that-outlives-the-command) keeps its board.

```sh
verlet --mock inspect fault
verlet --mock inspect backtrace --halt --json
verlet --mock inspect register USART1.CR1
verlet --mock inspect memory 0x24000fc8 56
verlet --mock board reset-halt --yes
verlet --mock board flash --dry-run
verlet --mock board flash --yes --halt
verlet --mock board verify
```

### Use a board that outlives the command

A session attached from a profile with that chip has one simulated board, which
all its clients share. It lasts until the session is detached.

```sh
session=$(verlet --mock-profile docs/examples/mock/h723.toml attach)
verlet inspect backtrace --session "$session" --halt
verlet board reset-halt --session "$session" --yes
verlet inspect core --session "$session"
verlet board run --session "$session" --yes
verlet detach "$session"
```

The signals keep running throughout, because the board and the generators do
not affect each other. A reset or flash happens in place and never closes the
session. Without `--elf`, a simulated board uses the bundled image. It never
reaches a real probe.

## Write a profile

```toml
[target]
id = "chassis"
chip = "STM32H723VG"

[[signals]]
id = "motor.speed"
type = "f32"
unit = "rad/s"
source = { sine = { frequency = 2, amplitude = 100 } }

[[signals]]
id = "telemetry.rx.overruns"
type = "u32"
source = { counter = { period_ms = 5000 } }

[[parameters]]
id = "motor.kp"
type = "f32"
default = 1.5
min = 0
max = 20

[peripherals.USART1]
rx_overrun = "telemetry.rx.overruns"
```

A key that Verlet does not know is an error, and so is a key on the wrong
kind of entry. The message names the line or the entry.

### Signals and parameters

| Key | Applies to | Meaning |
| --- | --- | --- |
| `id` | both | Required. Unique in the profile. |
| `path` | both | Place in the capability tree. Defaults to the ID. |
| `roles` | both | Defaults to `["signal"]` or `["parameter"]`. |
| `type` | both | `bool`, `u8`, `u16`, `u32`, `u64`, `i8`, `i16`, `i32` or `f32`. |
| `record`, `fields` | both | A record type name and its fields, in place of `type`. |
| `length` | both | Makes an array of this many elements. |
| `unit` | both | Unit of a scalar or of each array element. |
| `source`, `sources` | signal | One [source](#sources), or one for each array element. |
| `faults` | signal | [Times without a value](#faults). |
| `default` | parameter | Required. An array takes one value or a list. |
| `min`, `max` | parameter | Bounds of an `f32` or `u64`. Writes outside them are refused. |
| `operations` | both | Defaults to read and subscribe for a signal, read and write for a parameter. |
| `expose` | both | The operations a session offers. Defaults to `operations`. |
| `subscriptions` | both | [Polls and streams](#subscriptions). |

Use `expose` to declare an operation that the target does not offer. It then
appears in `capabilities --catalog` only.

A record field uses `name` in place of `id`. It takes its own `type` or
`record`, `length`, `unit`, source, default and bounds.

```toml
[[signals]]
id = "pack.status"
record = "PackStatus"
fields = [
  { name = "closed", type = "bool", source = { counter = { period_ms = 4000 } } },
  { name = "charge", type = "f32", unit = "%", source = { ramp = { from = 100, to = 20, period_ms = 60000 } } },
]
```

A value must fit its type exactly. `256` is not a `u8` and `1.5` is not a
`u32`. Integers keep all 64 bits, and a string such as
`"18446744073709551615"` works for TOML writers that stop at signed 64 bits.
An integer written for an `f32` must be exact in `f32`.

### Sources

| Source | Value |
| --- | --- |
| `{ constant = 3 }` | Always the same. An array takes one value or a list. |
| `{ counter = { period_ms = 10, start = 0, step = 1 } }` | Adds `step` every period and wraps at the width of the type. A `bool` toggles when `step` is odd. `f32` is refused. |
| `{ sine = { frequency = 2, amplitude = 100, offset = 0, phase = 0 } }` | `frequency` in Hz, `phase` in radians. Integer types round. |
| `{ ramp = { from = 0, to = 10, period_ms = 500 } }` | Rises or falls in a line, then starts again at `from`. |
| `{ noise = { seed = 7, min = -1, max = 1, period_ms = 1 } }` | A new uniform value every period. The elements of an array differ. |

`start`, `step`, `offset`, `phase` and the `period_ms` of `noise` are
optional. The table shows their defaults.

A value depends only on the profile and on target time. More watches, other
rates or a second process never change it.

### Subscriptions

By default a signal has one poll at up to 1000 Hz on the target clock. List
`subscriptions` to replace it.

```toml
subscriptions = [
  { id = "fast", acquisition = "stream", max_rate_hz = 200 },
  { id = "slow", acquisition = "poll", max_rate_hz = 10, clock = "host" },
]
```

`max_rate_hz` defaults to 1000 and `clock` to `target`. A `stream` is a
[scheduled mock stream](subscriptions.md#scheduled-mock-streams) at the
rate the watch asks for.

### Faults

```toml
faults = [
  { gap = "sensor bus busy", at_ms = 2000, for_ms = 200, every_ms = 5000 },
  { fail = "sensor lost", at_ms = 60000 },
]
```

A `gap` skips samples and the watch goes on. A `fail` ends the watch with
`source_failed`. A read at such a time fails with the reason in both cases.
Without `for_ms` the fault never ends. With `every_ms` it repeats. The first
fault in the list that applies wins.

### Chip and peripherals

`target.chip` names the part. `[peripherals.<instance>]` links metric keys to
signals of the profile, with the rules that apply to the
[declarations of a firmware image](stm32.md). They need an STM32 part name.
The same links appear in the CLI, in a shared session and in the Peripherals
branch of the desktop Browser.

The transport stays virtual. The chip name STM32H723VG also gives the session a
[simulated board](#use-a-board-that-outlives-the-command). Another chip name
gives no memory or register access. A link that names a
missing signal or has the wrong type stops the profile from loading. An
instance that the chip lacks is reported by `capabilities --check` and in the
Browser.

## Share a profile session

```sh
session=$(verlet --mock-profile docs/examples/mock/h723.toml attach)
verlet watch motor.speed --rate 100 --session "$session"
verlet write motor.kp 2 --expect 1.5 --session "$session"
verlet peripherals USART1 --session "$session"
verlet detach "$session"
```

The CLI checks the file and sends its text. `verletd` checks the text again
and opens no path. A daemon that predates profiles is reported as such. Stop
it and attach again.

## Load a profile in Rust

[`mock_profile::target`](../crates/verlet-core/src/mock_profile.rs) returns
an ordinary `MockTarget`. Add Rust callbacks to it for behavior that a
profile cannot describe.

## Limits

- A profile holds at most 256 KiB, 1024 signals and parameters, 4096 values
  in one sample and 65,536 values in one sample of everything together.
  Records nest up to 8 levels. Names, units and reasons hold 128 bytes.
- A profile has no scripts, procedures, enums or variable-length arrays.
  Parameters do not affect signals. The built-in PI demo does that in Rust.
- A profile does not simulate registers, tasks or a console.
