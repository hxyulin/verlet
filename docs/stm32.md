# STM32 peripherals and firmware diagnostics

The [H723 example](../crates/verlet-embassy/examples/h723-usart/README.md)
publishes driver diagnostics. The CLI browses the STM32H723VG offline.
The STM32 declaration macros, ELF associations, desktop browser and live
register reads below are proposals.

When live samples go missing, did the board's USART driver report errors,
did the firmware drop samples, or did the host reject a frame? The last two
have [link counters](guide.md#connect-over-serial). Compare them with the
driver's own reports to narrow down the cause.

## What the browser knows

| Source | Example | What it establishes |
| --- | --- | --- |
| Chip description | USART1 can use PA9 for TX | A routing option on the selected part |
| Firmware declaration | This build associates its telemetry error counters with USART1 | Which driver the application instrumented |
| Published observation | The RX driver has returned three overrun errors | A value observed by the running firmware |

Keep those sources visible in the UI. A possible pin route cannot establish
how the board is wired. A driver counter says what the driver reported.
None of those facts imply a debugger may read the peripheral registers.

## SDK sketch

Add an optional `stm32` feature to [`verlet-firmware`](firmware-sdk.md).
It defaults to off and adds no dependencies. The macros emit names and
references to existing signals. They need no HAL, peripheral access crate
(PAC) or per-chip feature. Keep any future HAL integrations that need
dependencies outside the portable SDK.

Declare the chip once at the application root. Associate metrics with an
instance next to its driver setup. The driver keeps ownership of the
peripheral, interrupt handlers and DMA buffers.

```rust
// Proposed, once per firmware image.
verlet_firmware::stm32::chip!("STM32H723VG");

// Existing SDK. The RX task is the sole publisher.
verlet_firmware::capabilities! {
    "telemetry.rx.overruns": u32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static RX_OVERRUNS [read, subscribe],
    }
    "telemetry.rx.framing": u32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static RX_FRAMING [read, subscribe],
    }
    "telemetry.rx.noise": u32 {
        roles: [signal], operations: [read, subscribe],
        mirror: static RX_NOISE [read, subscribe],
    }
}

// Proposed, alongside the driver.
verlet_firmware::stm32::peripherals! {
    USART1 {
        rx_overrun: "telemetry.rx.overruns",
        rx_framing: "telemetry.rx.framing",
        rx_noise:   "telemetry.rx.noise",
    }
}
```

The application chooses the signal ID. Moving telemetry to USART3 should
change the board declaration without breaking a chart. USART1 groups
resources. It consumes no capability ID, signature or stream slot. Keep
physical references scoped to a target and exact part.

### Capture driver observations

Wrap the concrete RX half in the H723 example before passing it to
[`serve`](../crates/verlet-embassy/src/lib.rs). At this boundary
[Embassy 0.6.0](https://github.com/embassy-rs/embassy/blob/84444a19eb57d978e3c09fcdc8e60cdd7278eb03/embassy-stm32/src/usart/mod.rs#L1996-L2000)
still has the specific USART error. The generic `embedded_io` error kind
seen by the link is `Other` for all these errors.

Forward each read once. On a matching error increment only its counter,
then return the original result. The [DMA ring error path](https://github.com/embassy-rs/embassy/blob/84444a19eb57d978e3c09fcdc8e60cdd7278eb03/embassy-stm32/src/usart/ringbuffered.rs#L231-L239)
and [USART overrun flag](https://github.com/embassy-rs/embassy/blob/84444a19eb57d978e3c09fcdc8e60cdd7278eb03/embassy-stm32/src/usart/ringbuffered.rs#L351-L361)
both produce `Error::Overrun`. Label the metric **Driver overrun reports**.
It cannot tell us how many bytes were lost or which path failed.

Use a single-writer increment helper in the example. Each counter uses
the existing [mirror](../crates/verlet-firmware/src/mirror.rs) operation
`slot.publish(slot.last().wrapping_add(1))`. The load and store are
separate. Concurrent writers could lose an increment. An interrupt count
would need its own mirror written only by that interrupt. Keep a boot's
totals across task restarts. Treat a reboot as a new baseline.

The existing link handles resynchronization. Never add a second reader,
touch the receive data register, clear a flag or start a timer to collect
these metrics. Keep the wrapper local until a second driver needs it.
Portable counter helpers and Cortex-M fault capture belong outside the
STM32 feature.

### Exposure and cost

- The host reads the existing scalar mirror through SWD. For serial,
  add `"telemetry.rx.overruns": [read, subscribe];` to the existing
  `expose!` list only when the application wants both operations.
  A cable-only client sees that scalar without the ELF or chip database.
- An association grants no operation. No change to the serial protocol,
  capability roles, sampling loop or probe memory policy is required.
- The [H723 release image](../crates/verlet-embassy/README.md#costs)
  grew by 496 bytes of flash and 36 bytes of static RAM, including
  12 bytes for the mirrors. This includes the receive wrapper and
  exposure of all three counters. It excludes stack and host traffic.

### ELF contract

The [current reader](../crates/verlet-core/src/elf/firmware.rs) checks
each `.verlet` row strictly. Leave those rows alone. Emit newline-terminated
JSON records in `.verlet.ext.stm32` input sections. Extend the existing
[linker script](../crates/verlet-firmware/verlet.x) with one non-loadable
output section, `.verlet.ext 0 (INFO) : { KEEP(*(.verlet.ext.*)) }`.
The output section name is vendor-neutral. Each record names its domain
and version so the host can dispatch records independently of link order.

```jsonl
{"domain":"stm32","v":1,"chip":"STM32H723VG"}
{"domain":"stm32","v":1,"instance":"USART1","metrics":{"rx_overrun":"telemetry.rx.overruns","rx_framing":"telemetry.rx.framing","rx_noise":"telemetry.rx.noise"}}
```

Require exactly one chip record when there are STM32 instances. Use a
unique exported symbol per chip declaration and per instance to catch
duplicates at link time. Validate again on the host. A missing extension
is normal. Reject malformed associations independently of the base
catalog. No record can supply a pointer, register address or access grant.

### Validation boundary

Check identifier syntax, duplicate metric keys and capability ID syntax
in the macro. Accept snake_case metric keys. Decode recognized keys into
typed host variants scoped to the peripheral kind. For USART, the three
keys above require readable `u32` signals. Preserve other keys as
`Custom` with their original spelling and the linked signal's type.
This lets a driver add a metric without waiting for an SDK release.

Resolve IDs after linking across modules. Report missing IDs, wrong types,
conflicting parts and instances absent from a known part in
`verlet capabilities --check`. Preserve ordinary reads when extension
validation fails. Without a chip description, mark instance validation
unchecked and still validate the signal references.

Use the exact part from the build. Start host validation with an H723VG
fixture based on the [metadata version used by the example](../crates/verlet-embassy/examples/h723-usart/Cargo.lock).
For this part `stm32-metapac` 21.0.0 describes USART1 RX on PA10 and TX
on PA9, both with alternate function 7. Its DMA entries name DMAMUX1
requests 41 and 42 respectively. Those request numbers are distinct from
the channels allocated by the application. Validate what the description
can establish. Show incomplete mappings as unchecked. Record the source
version with the fixture and review redistribution before shipping a
database.

Keep pin and DMA assignments out of the first ELF format. Repeating
`Uart::new` arguments in a second macro invites drift. Add declared routes
only when they can share an input with driver setup or be checked against
it. Checking that PA9 is *possible* cannot prove this build selected it.

Use a typed host representation for part, instance, pin, direction,
DMA channel, metric kind and capability ID. Preserve unknown identifiers
for display. Ignore unsupported extension versions with a diagnostic.
Never feed an unrecognized resource to the memory planner. A different
explicit chip selection blocks the overlay. For a serial connection with
no matching build identity, show only live signals and link diagnostics.

## Host catalog

Make the part description useful on its own. A developer with a board
schematic and no firmware should be able to look up USART1, see its pin
choices and inspect a register layout without connecting a probe.

The [generator](../crates/verlet-chip/generator/src/main.rs) converts
the metadata from the same pinned `stm32-metapac` release as the H723
example. The description records the package version, registry checksum
and format version. Only the generator depends on the PAC. The host
reads the bundled description without a network connection. The firmware
and portable session API need no database or per-chip Cargo features.

Load the instance index first. Each instance names a register block by
kind, version and block name. Parse a block on first expansion and cache
it within that description. Reuse the symbol browser's 64-row pages and
bounded search. Expanding, searching, hovering and restoring a workspace
must work with the probe unplugged.

| Available input | Browser shows |
| --- | --- |
| Exact chip, no ELF | Possible routes, interrupts, register layouts and field meanings |
| Annotated ELF | Declared instances, links to driver metrics and any validation errors |
| Annotated ELF, missing chip description | Declared associations marked unchecked, no inferred routes |
| Live serial catalog alone | Exposed signals with their operations, types and units |
| Recording alone | Captured values and saved provenance, with no probe access |

Chip descriptions carry no permission to read or write memory. Updating
a description must never silently reassign a saved metric.

## Client behavior

Show **Peripherals** in the existing browser when a part or an annotated
ELF is available. Start with resources declared by this build. Expanding
a node or searching is an offline operation. Let users inspect the other
resources on the selected chip separately. Keep possible routes in a
collapsed group. No extra panel is required.

```text
USART1
  Driver overrun reports    telemetry.rx.overruns    u32
  Framing errors            telemetry.rx.framing     u32
  Noise errors              telemetry.rx.noise       u32
  Possible routes
  Registers
```

Selecting a metric takes the user to the existing signal. Read, watch,
record, edit a chart and inspect history through its normal capability ID.
Keep the selected binding and clock. The sample time is when the counter
was observed. It cannot locate the interrupt that caused the increment.
Do not add the driver count to the link error count. One incident can
appear in both.

The [offline CLI](guide.md#browse-peripherals-offline) already lists chip
resources. Supplying an ELF to this command is a later step.

```sh
# What does this chip offer?
verlet --chip STM32H723VG peripherals USART1 --json

# Proposed lookup of a build's declarations
verlet --elf app.elf --chip STM32H723VG peripherals --json
```

An annotated row would add declaration status, validation status and
links to typed capability IDs to the chip description.
Keep the part description on the host. The daemon can later return the
validated associations with the catalog for desktop, CLI and MCP. A client
without a matching build should still work with the ordinary scalar
catalog. Never join by a coincidentally matching signal name.

## Register access is a separate decision

Keep the probe's RAM checks unchanged. A chip description can supply names,
field widths, enums and addresses for offline browsing. CMSIS-SVD
[`readAction`](https://arm-software.github.io/CMSIS_5/SVD/html/elem_registers.html)
can describe destructive reads. A missing annotation cannot establish
that a read is harmless. A register may also depend on the active clock,
power domain or peripheral mode. Check the exact part and revision against
[ST's reference manual](https://www.st.com/resource/en/reference_manual/dm00603761.pdf).

For example, the H723VG fixture uses the USART v4 block. Both `ISR`
at offset `0x1c` and `RDR` at `0x24` have the same 32-bit read access
annotation. The latter is the driver's receive data path. The browser
can show both layouts. Neither gets a read binding in the first release.

### Criteria for a later one-shot read

The current [RAM planner](../crates/verlet-core/src/probe/ram.rs) can
fetch the word containing a narrower value, batch adjacent words and
[retry failed transfers](runtime.md). Keep that behavior confined to RAM.
Do not add peripheral ranges to `--memory`.

1. Require an explicit read of one named register. Resolve the name on
   the session owner against its trusted description and a separately
   reviewed policy. A client-supplied address, ELF or description cannot
   grant access. Bind the policy to the part, supported silicon revisions,
   register block version and description digest. A shared device ID
   alone cannot establish an exact part.
2. Require a manual reference and reviewed access width, effects, clock
   and power conditions. Refuse FIFO data, read-to-clear, latching,
   write-only and unreviewed registers. If a precondition needs a register
   read, review that read as well. Report the specific unmet condition
   without accessing the payload. A clock check cannot prevent firmware
   from disabling the peripheral immediately afterwards.
3. Use the existing probe worker for one aligned 32-bit payload read,
   with no widening, batching, automatic retry or subscription. On
   failure return one error. A workspace restores the row unread.
4. Decode fields from that single word. Keep `raw: u32`, expose single
   bits as booleans and wider fields as unsigned integers. Display known
   names alongside their numeric tags. Preserve unknown tags and reserved
   bits. Two register reads have no shared snapshot guarantee.

Require a bench test of the access policy before enabling this path.
Defer register writes, debug freeze controls and fault injection.

## Implementation order and acceptance tests

1. **Driver counters.** Exercise the existing SDK in the H723 example
   before changing metadata. Inject successes, overrun, framing, noise,
   unrelated errors and cancellation through a fake reader. Check the
   matching counter increments exactly once, the result is preserved,
   and wrap and restart behave as specified. Share a counter with two
   clients and an MCAP writer on a virtual port. Test read-only and
   omitted exposure.
2. **Offline part lookup.** In parallel, generate the H723VG fixture
   and CLI listing. Check USART1 routes, alternate functions, DMA
   request numbers and register offsets against the pinned PAC. Assert
   zero probe transactions for listing, search and expansion.
3. **Firmware associations.** Add the feature, macros, linker section and
   host reader together. Compare H723 release builds with identical
   counters and exposure, varying only the annotations. Verify LTO keeps
   the sections outside loadable segments and compare flash and RAM.
   Check duplicate chip and instance declarations, missing references,
   wrong types, custom keys and older readers. A malformed extension
   must leave ordinary signals usable and name the offending resource.
4. **Shared browsing.** Show validated associations in the desktop and
   expose the same listing through the daemon. Verify existing watches
   and saved charts survive a peripheral change with stable metric IDs.
   Test a missing part description, an unmatched build and offline replay.
5. **Board check.** Check the schematic before flashing. Exercise normal
   traffic and a controlled receiver stall. Compare driver and link
   reports. Measure resource use and timing before adding a second
   peripheral family.
6. **Optional register snapshots.** For any later register operation,
   use a fake probe to assert the exact transfer log. A mismatched
   description causes no I/O. A disabled clock permits only the reviewed
   gate read. A failed payload appears once and never joins a RAM batch.
