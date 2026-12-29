# Live memory watches with probe-rs

The CLI and desktop default to **MEM-AP** over SWD. The optional `probe-rs`
feature in `verlet-core` supplies the same typed RAM reader for both modes.
We tested both on an [STM32H723VG bench](../crates/verlet-firmware/examples/h723/README.md)
with a J-Link OB at 1 MHz SWD. Neither mode guarantees uninterrupted execution.

- `AttachMode::MemAp` opens the Arm memory access port without starting a
  core debug session. It cannot use devices that need extra core setup.
- `AttachMode::Debug` creates a standard probe-rs session. Opening and
  closing it can halt the CPU and clear breakpoints.

Both modes default to reads. A [RAM edit](parameter-tuning.md#edit-a-scalar-in-ram)
opts in one direct scalar. The memory interface issues a byte, halfword or
word store at its natural alignment and flushes the transfer. A probe that
cannot store that width fails the request. Verlet never rewrites a wider
word to edit one lane.

For an [SDK parameter](firmware-sdk.md#write-over-swd), the worker writes
only to the firmware mailbox. It checks the reply before reading back the
published value. The session rejects direct RAM edits overlapping either the
parameter slot or its mailbox.

Run the [driver tests](../crates/verlet-core/src/probe/tests.rs) without
a board. They use the probe-rs fake core and never enumerate USB devices.

```sh
cargo test -p verlet-core --features probe-rs-batch,elf --lib probe::
```

## Driver source

The driver depends on how you install the CLI, desktop or daemon.

| Installation | probe-rs driver |
| --- | --- |
| GitHub release download or `cargo binstall` using the host ZIP | Patched 0.32.0 |
| Build from a Verlet Git checkout or the command below | Patched 0.32.0 |
| `cargo install` from crates.io or a crates.io library dependency | Upstream 0.32.0, even with all features enabled |

To compile the patched CLI yourself, use the package name from the release tag.

```sh
cargo install --git https://github.com/hxyulin/verlet --tag v0.1.0-alpha.2 --locked --features mock verlet-cli
```

The [patch](https://github.com/hxyulin/probe-rs/compare/48f5e4d53c690a1d40c2454033c6f785b4f4f95c...7f433c5e7b06a7d3718a56bb7fc690bafc5405d3)
reduces USB round trips on CMSIS-DAP probes in three ways.

- It sends the memory address and data reads in the same command when they fit.
- It packs reads of scattered words into a command without reading the intervening memory.
- When the probe reports enough packet buffers, it sends independent RAM
  requests before earlier replies arrive.

On our [DM-MC02 bench](swd-performance.md#cli-recording-on-the-board), the CLI
captured 97.65% of requested samples with the patch and 76.07% with upstream
probe-rs at 4 MHz SWD and 1 kHz per signal. Both captured 99.90% at 500 Hz.
These runs used adjacent words and a Horco CMSIS-DAP probe. The patch leaves
J-Link transfers, attachment and breakpoint handling unchanged.

The [workspace manifest](../Cargo.toml) pins both probe crates to the
[same fork revision](https://github.com/hxyulin/probe-rs/tree/7f433c5e7b06a7d3718a56bb7fc690bafc5405d3).
Git builds of the host tools enable `verlet-core/probe-rs-batch`. The registry
package excludes the [build script](../crates/verlet-core/build.rs) that
enables the fork APIs. Linux CI exercises both paths.

Keep the two revisions together on upgrades. Recheck the attach and drop
paths and compare the [bench results](swd-performance.md).

### Removing the fork

Most of the patch can go after the next probe-rs release. The upstream
replacements are already merged, but 0.32.0 was still the latest release on
29 December 2026 and does not contain them.

| Patch | Upstream replacement | Difference |
| --- | --- | --- |
| Address and data in one command | [#4345](https://github.com/probe-rs/probe-rs/pull/4345) | Reads larger than one packet send the address separately |
| Several independent requests in flight | [#4331](https://github.com/probe-rs/probe-rs/pull/4331) | Covers block reads within one 1 KiB page |
| Scattered words in one command | [#4345](https://github.com/probe-rs/probe-rs/pull/4345) | Sends one packet at a time when the words need several |

[#4571](https://github.com/probe-rs/probe-rs/pull/4571) proposed keeping
requests in flight across pages and scattered packets. It was closed without
merging. Its author measured about an 8% gain in reads after the review fixes.

When a release contains #4331 and #4345:

1. Replace both Git dependencies in the [workspace manifest](../Cargo.toml)
   with that release.
2. In the [probe link](../crates/verlet-core/src/probe/link.rs), replace
   `read_independent_32` with `read_32`. Replace `read_scattered_32` with
   `execute_memory_operations` and `Read32` operations, and check the result
   of each operation.
3. Repeat the [board recording](swd-performance.md#cli-recording-on-the-board)
   at 1 kHz and time reads of scattered words. Compare both with the fork.
4. If the rates hold, remove the `probe-rs-batch` feature, the
   [build script](../crates/verlet-core/build.rs) with its two `cfg` flags and
   the CI step that tests the published release separately. Update the
   [driver diagnostics](#probe-diagnostics), which report the patch.

Verlet has not been built or measured against these upstream changes. If the
bench shows a loss, keep the fork and propose only the missing part upstream.

## Why the attachment matters

In probe-rs 0.32.0, both [session creation][open] and [drop][drop] call
[`clear_all_hw_breakpoints`][clear]. It uses [`halted_access`][halt] to stop
running cores and resume them afterwards. This happens even for one RAM read
with no breakpoints installed. The halt timeout gives no bound on time stopped.
Keeping one connection open reduces the number of interruptions but leaves
the first and last one.

For a motor controller, a pause can separate sampling the clock from queuing
a CAN command. A reply deadline based on that old timestamp may already have
expired when the command enters the queue. Keep the firmware's queue-time
timestamp even if the host no longer asks the MCU to halt.

### What we measured on OmniCtrl 2 Pro

The CLI resolved ten scalar fields from the flashed ELF. SWD reads returned
the expected `i16` value of −1234, `f32` value of 12.5 and enabled data cache
flag. A recording of the wave replayed on a second machine with all 150
samples intact. Host recording gaps and missed firmware deadlines measure
different things.

The first MEM-AP sample after reset already showed 43 missed 1 ms periods
and a maximum update interval of 44,530 µs. The count stayed at 43 across
11 MEM-AP sessions. We then alternated five standard debug sessions with
five MEM-AP checks. Each debug session added 81 to 83 missed periods,
including the interval through close. Four more MEM-AP sessions left the
count at 454. The maximum stayed at 44,530 µs throughout.

Both AXI words advanced between the surrounding DTCM heartbeat reads in
all 25 sessions with D-cache enabled. These sequential reads cannot prove
cache coherence. The timer measures firmware update intervals. It cannot
identify the cause of a pause or exclude stalls shorter than a period.

### What the prototype showed

An isolated test used `FakeProbe::with_mocked_core()`, the built-in
`STM32H723VG` definition, SWD and one aligned read at `0x24000000`. The
trace covers open through close. A halt request means a write to DHCSR
with `C_HALT` set. The last column counts all writes logged by the fake core.

| Path | Halt on open | Halt on close | Writes |
| --- | --- | --- | --- |
| Stock 0.32.0 debug session | Yes | Yes | 24 |
| Debug session with automatic breakpoint cleanup disabled | No | No | 4 |
| Stock 0.32.0 MEM-AP | No | No | 0 |

All three returned the same fake word. The patched default produced the
stock trace. With cleanup disabled, the session still wrote the H7
[debug control register][h7] twice, enabled halting debug and cleared debug
fault status. The fake does not model probe firmware, debug port traffic,
bus contention, caches or elapsed time. Zero logged writes is specific to
the fake core. The probe still configures the debug port and access port.

### Breakpoint preservation

Switching to the MEM-AP after calling `Probe::attach` is too late. The
session has already cleared breakpoints and will do so again on drop.
The direct path gives up the high-level core, flashing and RTT APIs.
[Board tools](desktop.md#board-tools) take a separate, exclusive lease.
Flash programming opens a full probe-rs session. Verification, core
control and [inspection](debug-inspection.md) use MEM-AP directly.
Control and capture can write debug registers. These operations never
run as part of a live watch.
The [RTT console](guide.md#read-an-rtt-console) uses probe-rs memory
transfers directly. Consuming an [RTT up channel][rtt] writes its read
offset into RAM, so the attachment must opt in. See the
[worker and ring checks](firmware-runtime.md#rtt-on-the-probe-verlet-already-owns).

For full `probe_rs::Session` attachments, a future opt-in breakpoint
policy is feasible. Keep automatic cleanup as the upstream
default. Store the policy when constructing the session so it applies on
every exit, including failed setup. Skip only the two automatic clears.
Keep device shutdown hooks and explicit breakpoint operations intact.

Preserving breakpoints leaves stale comparators armed. Enabling debug with
one installed can itself cause a halt. A client that installs breakpoints
must clean up its own. Other chips can also run different attach sequences.
Name the option for breakpoint preservation and make no promise of uninterrupted
execution. Revisit this policy if a full session becomes necessary.

## Probe diagnostics

Run `verlet diagnostics` to see the local probe-rs version, whether the
build includes the Verlet patch and whether it supports CMSIS-DAP batching.
This command works without a board or daemon. It requires a build newer
than 0.1.0-alpha. Use the same checkout for the CLI and daemon.

For an attached SWD session, run a watch in one terminal and inspect the
same session from another. Use the ID printed by `verlet attach`.

```sh
verlet watch drive.speed --session <id> --rate 100
verlet diagnostics --session <id>
verlet diagnostics --session <id> --json
```

The session reports the daemon's driver, adapter, attachment mode,
requested clock and driver-reported clock. Auto appears as `null` in
`requested_khz`. A patched build can still report `batch_active: false`,
for example with a J-Link. Active means the driver can pack compatible
reads on this connection. A single word may still travel alone.

Rates cover the last complete second since attach or since each subscription
started. They show `null` in JSON until the first full interval ends.

- Payload counts successful RAM read bytes, including block padding, guard
  reads and firmware checks. Host read busy time includes failed calls.
  Neither measures physical SWD utilization. USB latency contributes to busy
  time. Writes and opening the memory port are excluded.
- Each source shows successful observations per second over requested Hz.
  Two readers sharing one subscription contribute one row. Samples and
  missed slots accumulate until that subscription ends. A gap of six slots
  counts as six misses. A reader falling behind the history buffer adds none.
  Rates count completions. Scheduling jitter can move a sample across the
  interval boundary, so a 100 Hz watch can briefly show 99 or 101 Hz.
- Read errors count failed memory calls since attach. One call may affect
  several signals. The byte, microsecond and cumulative counters use decimal
  strings in JSON.

Requesting diagnostics does not read the target or reset any counters.

## SWD clock and polling rate

**Auto** requests 4,000 kHz. Only a driver rejection of an unsupported
clock before attachment retries at 2,000, 1,000 and finally 400 kHz.
An explicit clock such as `--speed-khz 10000` makes one request.
Initial attachment stops on other errors.
[Link recovery](runtime.md#recovering-a-managed-probe) keeps the selected clock.
If a probe accepts a clock but SWD traffic fails, select
1,000 or 400 kHz and reconnect.

The OmniCtrl probe reported a 48 MHz base clock and a minimum divisor of
24. Its [J-Link driver](https://docs.rs/crate/probe-rs/0.32.0/source/src/probe/jlink/speed.rs)
computes a 2 MHz ceiling before talking to the MCU. Other adapters have
different limits. [CMSIS-DAP](https://arm-software.github.io/CMSIS-DAP/latest/group__DAP__SWJ__Clock.html)
accepts a maximum frequency and returns status. Its probe-rs driver reports
the requested maximum. Measuring SWCLK requires external equipment.

The desktop starts a RAM watch at 50 Hz. The host accepts 1 to 1,000 Hz
per watch. The [managed worker](runtime.md#probe-io) groups adjacent RAM words
that are due together. With the patched CMSIS-DAP driver it can also pack separated addresses
without reading the intervening words. Each pointer
hop adds a transfer. USB latency and probe
firmware can dominate transfer time even at 10 MHz. A clock setting alone
cannot predict the sustainable watch rate. Increase rates while checking
the missed count and [gap events](subscriptions.md). The scheduler skips
late slots and preserves their count instead of issuing a burst of stale reads.
These limits apply to host polling. SWD reads require no firmware protocol
or on-target sample buffer.

See the [DM-MC02 measurements](swd-performance.md) for the cost of opening
a memory interface, combining reads and keeping multiple USB requests in flight.

## Opening a live watch

1. `ProbeSelector::list` enumerates probes without attaching. Pick an
   unambiguous interface. A probe selector cannot identify the board or
   its running firmware.
2. Create a `ProbeLayout` with `ProbeMemory::new(chip)?.layout(target, signals)`.
   Each `MemorySignal` gives a capability ID, a `MemoryRead`, optional unit and
   optional maximum polling rate. Leave the rate unset for read only.
   Mix explicit addresses with [ELF-derived reads](elf.md) in one layout.
   The `F32Signal` constructor path and `ProbeMemory::bind_elf` for one
   inferred scalar remain available.
   Call `Runtime::attach_probe(layout, selector, speed_khz, mode)`
   with `SwdSpeed::Auto` or a nonzero speed in kHz, and `AttachMode::MemAp`
   or an explicit `AttachMode::Debug`. The
   [CLI examples](guide.md#read-and-watch-a-board) use this path.
3. Before opening a probe, the [driver](../crates/verlet-core/src/probe.rs)
   checks the complete layout against the built-in chip definition.
   It requires one Cortex-M core, the default debug port and APv1.
   Each aligned word must fit entirely in a readable RAM region accessible
   to that core. This check cannot prove the firmware type or address.
4. The driver [reserves the interface](sessions.md#one-owner-per-open-interface)
   and sets SWD speed. `Session::probe_speed_khz` and `ProbeTarget::speed_khz`
   expose the driver-reported value.
   The [connection](../crates/verlet-core/src/probe/link.rs) uses either
   [`attach_to_unspecified`][attach] with the chip's Arm sequence or a
   standard debug attachment with default permissions. It never switches
   modes on error. Changing modes requires closing the owner first.

## Memory reads

A direct scalar read uses one aligned word through the core's
[`memory_interface`][memory]. For an 8- or 16-bit value the reader extracts
the corresponding little-endian bytes from the containing word. The
entire word must be readable RAM. Halfwords require even addresses.
The reader preserves signedness and float bits. A boolean occupies one
byte and accepts only zero and one.

For [guarded enum values](elf.md#guarded-reads), keep the complete
`MemoryRead` returned by `ElfIndex::resolve_read`. Reconstructing a read
from just its address and type discards the tag conditions.

`MemoryRead::at(address, ty).offset(8)?.dereference(4)` loads the pointer
at `address + 8` and reads `ty` at the pointer value plus four bytes. Each
additional pointer step costs one transfer. Every sample starts at the
static base and checks each new transfer against the same RAM map.
A null pointer, overflowing displacement, invalid destination or invalid
boolean produces `sample_gap` on a read or a recoverable gap on a watch.
A pointer can change between transfers. Separate reads cannot establish
a consistent snapshot.

### Scalar mirrors on Cortex-M7

The [optimized Rust fixture](../crates/verlet-core/tests/fixtures/elf/mirror.rs)
publishes a local float with `publish_f32!("verlet.yaw.error", error)`.
The macro evaluates the expression once and stores its bits in an
`AtomicU32`. The fixture linker puts the four-byte slot at `0x20010000`
in DTCM. This offline fixture has no startup code. A running application
must initialize the slot, for example by placing it in its zeroed BSS.
Zero cannot distinguish startup from a published zero. The last store
wins and polling can skip updates.

On STM32H723, [DTCM bypasses the Cortex-M7 data cache](https://www.st.com/resource/en/application_note/dm00306681.pdf#page=7).
Both attachment modes use the same memory interface. The
[probe-rs 0.32.0 AHB3 implementation](https://docs.rs/crate/probe-rs/0.32.0/source/src/architecture/arm/ap/memory_ap/amba_ahb3.rs)
sets CSW bit 27 (`HPROT[3]`, cacheable). The DTCM example requires no
cache maintenance. Check debug access behavior separately for cached RAM.

## Shared watches

Each client calls `runtime.client().open(id)` with the returned session ID.
All handles share one probe and subscription registry. Each `Session::read`
acquires a fresh value. No probe handle crosses the client boundary.

The [managed worker](runtime.md#probe-io) schedules shared polls and services
one-shot reads. Use `Watch::recv_timeout` to wait for an event. On shutdown
or disconnect, the worker finishes any in-flight transfer and releases the
interface. A stale handle cannot submit work on a replacement.

For direct, synchronous control, use `ProbeTarget::attach` and
`ProbeTarget::open`. Call `ProbeTarget::sample_due` when a watch starts
and whenever `next_poll_in` reaches zero. Recheck the delay when a reader
joins. Clients call `Watch::poll` to drain their own cursors. Compatible
watches share one acquisition per deadline. The host stamps completed reads
with a monotonic clock. A [gap after a slow read](subscriptions.md#bounded-delivery)
can share the previous sample's timestamp.

One mutex serializes transfers outside the session registry lock.
A failed RAM poll counts toward the
[read failure limit](failures.md#reads-and-watches).
A managed MEM-AP worker can [recover a lost link](runtime.md#recovering-a-managed-probe)
when it can verify the same boot.
Closing the owner releases the probe
after in-flight work, even if sessions or watches still exist.

## Still open

- Measure [identity checks](firmware-identity.md) and RAM freshness on
  hardware. Legacy images require manual verification. A single word
  provides no multiword coherence guarantee.
- Compare both modes and the isolated breakpoint-preserving prototype on
  the same board. The memory-read fork keeps upstream's breakpoint behavior.

## Acceptance checks

- Trace open, one read, repeated polls, failed setup and close. Reject any
  core halt, step, reset, breakpoint change or target-memory write in the
  MEM-AP watch path. Test busy probes and inaccessible RAM without escalation.
- Attach two readers, drop one and confirm the transfer count stays at one
  per deadline. Rejoin, unplug during a read and check both clients' gaps on recovery.
  Keep the probe unplugged past the deadline and check both terminal errors.
- On an inert bench with outputs disabled, record an independent GPIO
  heartbeat and CAN traffic before, during and after repeated attachments.
  Compare maximum gaps, missed deadlines, boot identity and feedback loss
  against an unattached baseline. Include a cold start without a prior
  debugger session. Test the actual probe model, firmware and SWD speed.
  A successful read or eventual recovery cannot establish timing continuity.

[open]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/session.rs.html#180-214
[drop]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/session.rs.html#1054-1073
[clear]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/session.rs.html#1005-1027
[halt]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/session.rs.html#593-623
[h7]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/vendor/st/sequences/stm32h7.rs.html#63-96
[attach]: https://docs.rs/probe-rs/0.32.0/probe_rs/probe/struct.Probe.html#method.attach_to_unspecified
[memory]: https://docs.rs/probe-rs/0.32.0/probe_rs/architecture/arm/trait.ArmDebugInterface.html#tymethod.memory_interface
[rtt]: https://docs.rs/probe-rs/0.32.0/src/probe_rs/rtt/channel.rs.html#376-434
