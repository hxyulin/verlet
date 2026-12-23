# Firmware runtime over USART, USB and RTT

The [serial link](guide.md#connect-over-serial) supports typed discovery,
reads and subscriptions without an ELF. The firmware can run in a
superloop or use the [Embassy adapter](#embassy-integration).
[Implementation status](#implementation-status) separates available
features from the plans for USB, a bidirectional RTT runtime and active [CAN](can.md).

The goal is a board that describes and streams its own signals. A host
with a serial cable and no ELF can list typed signals, read them and watch
them with target timestamps. Checked parameter writes follow in a later
stage.

## What exists today

- [`verlet-firmware`](firmware-sdk.md) is `no_std` and has no dependencies.
  `signals!`, `watch!`, `capabilities!` and `swd_parameters!` write
  descriptions into the non-loadable `.verlet` section. The host needs the
  matching ELF and a debug probe to use them.
- A `Mirror` is one scalar slot with an atomic store. A `swd::Slot` holds a
  parameter's active value, revision and key. Both live in RAM that any
  firmware context can read.
- [`exchange`](firmware-sdk.md#carry-requests-over-your-own-transport)
  queues checked scalar writes from a transport context to the control tick.
  The host has no binding for it.
- [`verlet.identity-v1`](firmware-identity.md) publishes the build ID, boot
  ID and a heartbeat in RAM for a probe.
- The host accepts mock, SWD and serial connections. The serial driver
  pushes timestamped frames and gaps through a
  [producer](subscriptions.md#incoming-streams).
- [`firmware.md`](firmware.md) proposes records, procedures and a runtime
  selection. It sets the [Fleet H7 targets](firmware.md#fleet-h7-acceptance-targets).
  None of its macros exist.
- Fleet firmware runs Embassy (executor 0.10, `embassy-stm32` 0.6,
  `embassy-usb` 0.6) with a 1 kHz `Ticker`. Boards that initialize
  `rtt-target` 0.6 can log defmt on RTT up channel 0. Check for
  `_SEGGER_RTT` in the specific build. A defmt table alone does not
  establish that the firmware runs an RTT logger. Gimbal boards expose one vendor USB
  interface to the vision PC. The tunnel infantry chassis exposes 97
  signals and 20 parameters over SWD. The inspected build does not include an updater.
  The DM-MC02 linker script caps the application at 384 KiB for a future one.

## Implementation status

The host and firmware share the protocol below. The test suite uses an
in-memory pipe and a virtual serial pair. Real board measurements remain
part of the [hardware plan](#implementation-order).

| Part | Where | State |
| --- | --- | --- |
| `expose!` and the runtime catalog | `verlet_firmware::runtime`, `expose!` | Done for mirrors (`watch!`, `capabilities!`) and `swd_parameters!` rows |
| `Runtime`, `Sampler`, `Port`, `FramedPort` | `verlet_firmware::runtime` | Done, read-only |
| `HELLO`, `DESCRIBE`, `READ`, `SUBSCRIBE`, `UNSUBSCRIBE`, `PING`, `SAMPLE` | `runtime::wire`, `runtime::port` | Done |
| `WRITE`, `STATE` | | Not implemented. `WRITE` answers status 5, `STATE` status 1 |
| `TRACE` | `runtime::Trace`, `Session::drain_trace` | Done behind the `trace` feature of `verlet-firmware`. Status 5 without a profiler in `Config::trace`, status 1 without the feature |
| COBS and CRC-16 framing | `runtime::frame` | Done. The three byte examples in this document are unit tests |
| Host link | `verlet_core::link` | `link` supports a byte pipe. `serial` adds a host serial port |
| Session binding | `verlet_core::link::attach` | Done. Each exposed ID gets a `runtime` binding with the target clock |
| CLI, desktop, daemon, MCAP | [Serial guide](guide.md#connect-over-serial) | One daemon session owns the port |
| `verlet-embassy` | [Crate example](../crates/verlet-embassy/src/lib.rs) | USART task with split async receive and transmit |
| Raw serial console | [CLI and daemon](guide.md#read-a-raw-serial-console), [desktop](desktop.md#read-a-raw-serial-console) | Receive-only UART or USB CDC serial port. No firmware runtime required |
| RTT console | [CLI and daemon](guide.md#read-an-rtt-console), [desktop](desktop.md#read-an-rtt-console) | Up channels, text, raw bytes and defmt |
| USB, bidirectional RTT runtime, CAN adapter | | Not implemented |

Run the firmware and host tests together.

```sh
cargo test -p verlet-firmware runtime
cargo test -p verlet-core --features link --lib --test link
cargo test -p verlet-embassy
# The virtual serial pair runs on Unix.
cargo test -p verlet-core --features serial --test serial
cargo test -p verlet-daemon --test serial
cargo test -p verlet-cli --features mock --test service serial
cargo test -p verlet-desktop joined_serial_tab
```

### Acceptance tests without hardware

The numbers refer to the [list below](#without-hardware). The firmware
tests are in `crates/verlet-firmware/src/runtime/tests.rs` and
`runtime/frame.rs`. The link tests join a firmware `Runtime<4, 1024>` and
the host client through an in-memory pipe with a virtual clock, in
`crates/verlet-core/tests/link.rs`.

| Test | State | Gap |
| --- | --- | --- |
| 1 Codec | Passes | |
| 2 Resync | Passes | |
| 3 Discovery | Passes against the macro inputs | A host build emits no `.verlet` section, so the test does not compare with ELF rows |
| 4 Exposure | Passes | |
| 5 Zero cost | Measured once by hand, see below | No checked-in Arm fixture or test |
| 6 Sharing | Passes | |
| 7 Replace | Passes | |
| 8 Overload | Passes | |
| 9 Wire loss | Passes for lost, duplicated and cut frames and 20 rapid set changes | A host unit test covers sequence wrap, stale frames and ambiguous gaps |
| 10 Lease | Passes for both cases | |
| 11 Reset | Passes | |
| 12 Identity | Not done | The host reports the build and boot ID and matches no ELF |
| 13 Daemon and recording | Virtual serial pair | CLI, MCP and a daemon recording share a serial port on Unix |
| 14 RTT | Console tests pass | Simulated RAM, multiple readers, wrapped and full rings, malformed descriptors and defmt frames |
| 15 Stage 2 | Not done | |

### Differences from the proposal

- **Operations.** `expose!` accepts `read` and `subscribe`. `write` does
  not compile yet. `Config::operations` is the port mask, with
  `Operations::READ` and `Operations::ALL`.
- **Config.** `Config::DEFAULT` has `tick_us` 0 and `Link::UNMETERED`.
  With `tick_us` 0 the device refuses every `SUBSCRIBE`. `Config` also
  has `max_message`, `wake` and `identity`. `identity` takes the
  `swd::Identity` of the image, and `HELLO` reports zeros without one.
- **Faults.** `FramedPort::receive_fault` reports a UART framing, noise or
  overrun error. It discards input up to the next delimiter and counts one
  error. `Port::count_fault` is the same counter for a message transport.
- **Descriptor size.** A descriptor is 36 bytes on `thumbv7em-none-eabihf`,
  not 24, and each `expose!` row adds an 8-byte table entry. The ID and
  unit strings come on top, so the estimate of 50 bytes per signal in the
  [budgets](#budgets-and-how-to-measure-them) is low.
- **Symbols on the host.** A declaration exports `verlet.rt.<id>` on every
  target, so the in-memory tests link the same way as firmware. A host
  binary that declares one ID twice now fails to link.
- **Stale completions.** `Port::sent` carries no token. After a lease
  expiry or `link_down` it ignores completions until the transport calls
  `pending_message` again. An adapter that has fetched a new message must
  drop a late completion for the old one itself.
- **Host types.** A serial target has `Device::Serial`, `Interface::Runtime`
  and `Transport::Usart`. Its bindings use `Source::Runtime`.
- **Host worker.** `Runtime::attach_serial` opens and services the port on
  a worker thread. A custom pipe can instead use `Attached::service` to
  run one turn of the driver at a time.
- **Limits.** The host reports catalog limits on `link::Entry`. The
  session descriptors of read and subscribe carry none.
- **Sequence span.** The host rejects an exact half-range jump. It also
  rejects a gap of at least 2³¹ nominal sample periods on the target clock.
  The same checks apply to the final counter when replacing a subscription.

### Measured so far

| What | Result | How |
| --- | ---: | --- |
| Unexposed descriptors, added loadable bytes | 0 | `examples/motor` on `thumbv7em-none-eabihf`, `rust-lld`, LTO, `opt-level = "s"`. Loadable bytes equal the checked-in `motor.elf` (106), `swd.elf` (1,724) and `signals.elf` (2,166), and no `verlet.rt.*` symbol remains |
| `Runtime<4, 1024>` | 2,432 B | `size_of` on `thumbv7em-none-eabihf` |
| `FramedPort` | 584 B | `size_of` on `thumbv7em-none-eabihf` |
| Descriptor, table entry | 36 B, 8 B | `size_of` on `thumbv7em-none-eabihf` |
| [H723 USART example](../crates/verlet-embassy/examples/h723-usart/README.md) | 26,192 B flash, 5,512 B static RAM | Entire release image with Embassy, HAL, both tasks, DMA buffers and three RX counters. Flash includes initialized data and alignment. RAM excludes stack. |

The runtime and the framed port together take 3,016 B of static RAM,
before any transport buffer. The incremental flash cost in an existing
application, tick time and throughput have not been measured. The core uses only atomic loads and stores,
but no Cortex-M0 build has checked that. Windows targets and GNU `ld` are
still untested.

## Summary of the proposal

```text
control tick      mirrors, parameter slots ──► Sampler::sample(now_us)
                                                  │ whole records, never waits
runtime core      catalog · subscription sets · sample ring · request handler
(verlet-firmware)                                 │ logical messages
framing           COBS + CRC-16 byte frames       │ (CAN uses its own framing)
transport glue    USART · USB bulk · RTT          │ bytes
(verlet-embassy, or application code)
```

| Question | Decision |
| --- | --- |
| Where the runtime lives | A new `runtime` module in `verlet-firmware`. It stays `no_std`, dependency-free, allocation-free and poll-based. |
| What it exposes | Scalars that already have storage: mirrors and parameter slots. One `expose!` list selects IDs and operations. |
| Discovery | The firmware serves a typed catalog from flash. The host needs no ELF. |
| Messages | One logical message format for every transport. Byte streams wrap each message in a COBS frame with a CRC-16. |
| Sampling | The control tick copies due values into a bounded ring. It never encodes, waits or touches a peripheral. |
| Time | Samples carry actual target microseconds and a separate sequence. This preserves jitter and makes losses countable. |
| Embassy | An optional crate, `verlet-embassy`. The core calls one wake hook and knows no executor. |
| Writes | Stage 2. They reuse `exchange::Request`, its reject codes and the boot check of the v2 mailbox. |

The first slice is USART, read-only, scalar-only. USB and RTT reuse the
same core and framing and add only transport glue.

## First slice from the developer's side

### Firmware

This example extends the one in the [SDK guide](firmware-sdk.md). The
sketches omit board setup and task startup. See the
[Embassy example](../crates/verlet-embassy/src/lib.rs) for the wake
callback and shared clock.

```rust
use core::sync::atomic::{AtomicU32, Ordering};
use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime};

// Existing: a slot per value, described in the ELF.
static TICKS: AtomicU32 = AtomicU32::new(0);
verlet_firmware::capabilities! {
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: static TICK_SLOT [read, subscribe], }
}

// Select the operations available on this link.
verlet_firmware::expose! {
    static CATALOG;
    "loop.ticks":  [read, subscribe];
    "motor.error": [read, subscribe];   // declared by a watch! elsewhere
    "motor.kp":    [read];              // a swd_parameters! row
}

fn main() -> ! {
    // 4 subscription sets, a 1024-byte sample ring.
    let mut runtime = Runtime::<4, 1024>::new(&CATALOG, Config {
        tick_us: 1_000,            // nominal period of Sampler::sample calls
        link: Link::serial(921_600), // reserve 20% for control and headroom
        ..Config::DEFAULT
    });
    let (mut sampler, port) = runtime.split();
    // Start a transport context with FramedPort::new(port).
    // For an Embassy task, put runtime in static storage before split().
    loop {
        wait_for_tick();
        let tick = TICKS.fetch_add(1, Ordering::Relaxed);
        TICK_SLOT.publish(tick);
        control_step();                   // publishes motor.error with watch!
        sampler.sample(now_us());         // last call of the tick
    }
}
```

Without an executor, the transport context is a loop or an interrupt
handler that moves bytes.

```rust
fn serve(port: &mut FramedPort<'_>, uart: &mut impl MyUart) {
    port.poll(now_us());
    let mut chunk = [0; 32];
    let n = uart.read_available(&mut chunk);   // never blocks
    port.receive(&chunk[..n], now_us());
    let sent = uart.write_available(port.pending());
    port.advance(sent);
}
```

With Embassy, set `Config::wake` to a function that calls
`NOTIFY.signal()` and pass `verlet_embassy::now_us()` to `sampler.sample`.
One task replaces the transport loop.

```rust
static NOTIFY: verlet_embassy::Notify = verlet_embassy::Notify::new();

#[embassy_executor::task]
async fn verlet_link(
    mut port: FramedPort<'static>,
    mut rx: RingBufferedUartRx<'static>,
    mut tx: UartTx<'static, Async>,
) -> ! {
    verlet_embassy::serve(&mut port, &mut rx, &mut tx, &NOTIFY).await
}
```

### Host

Use `--serial` and `--baud` for a serial port. `--usb` is planned.
Use `attach` below to keep the same session across commands.

```sh
# No ELF, no probe. The catalog comes from the board.
verlet --serial /dev/tty.usbserial-A1 --baud 921600 capabilities
verlet --serial /dev/tty.usbserial-A1 --baud 921600 read motor.kp --json
verlet --serial /dev/tty.usbserial-A1 --baud 921600 \
  watch motor.error --rate 100 --jsonl
```

An excerpt showing three missed observations follows.

```jsonl
{"kind":"schema","id":1,"types":["f32"]}
{"kind":"stream","id":1,"target":"serial-A1","capability":"motor.error","binding":"runtime","acquisition":"stream","schema":1,"type":0,"unit":"rad/s","rate_hz":100}
{"kind":"clock","stream":1,"source":"target","unit":"us"}
{"kind":"sample","stream":1,"sequence":"0","time_us":"4200000","value":0.5}
{"kind":"sample","stream":1,"sequence":"1","time_us":"4210000","value":0.48}
{"kind":"gap","stream":1,"sequence":"2","time_us":"4250042","count":"3","code":"sample_gap","reason":"missing samples, time marks first received sample after loss"}
{"kind":"sample","stream":1,"sequence":"5","time_us":"4250042","value":0.46}
```

A shared session works as it does for a probe.

```sh
session=$(verlet attach --serial /dev/tty.usbserial-A1 --baud 921600)
verlet watch loop.ticks --session "$session" --rate 1000 --count 5
verlet record --session "$session" motor.error --rate 100 -o run.mcap
```

With a matching ELF the host adds what only the ELF knows: catalog-only
declarations, source locations and, with a probe, memory bindings. With a
mismatched ELF it keeps the board's own catalog and ignores the file, as
[capability discovery](capabilities.md#where-declarations-come-from)
already requires.

## Exposure and the runtime catalog

### What `expose!` does

Each bound declaration gains one loadable descriptor: the ID, scalar type,
unit, bound operations, limits and the address of its slot. The descriptor
has the linker symbol `verlet.rt.<id>` and sits in its own input section.
`expose!` names descriptors by that symbol and builds a table of
references in declaration order. Reject duplicate IDs when building the catalog.

- An ID that no declaration binds fails the link with an undefined symbol.
- A descriptor that `expose!` does not name is unreferenced. The linker's
  section garbage collection removes it, with its ID and unit strings. An
  unexposed descriptor should add no flash. Check this on each linker.
- The runtime masks each row's operations with the operations its
  declaration binds. Listing `write` on a mirror exposes nothing extra.
  [`verlet capabilities --check`](firmware-sdk.md#check-an-image-in-ci)
  reports such a row from the ELF.
- A [`Port`](#core-api) also has an operation mask. A build can expose
  writes on the bench USART and leave a USB build read-only. Report only
  effective operations and hash those exact rows for the active link.
- A build using the runtime has one `expose!` list. Review that list to see what a
  cable can reach.

An initial scratch build outside this repository tested the mechanism on
`thumbv7em-none-eabihf` with Rust 1.100.1 and `rust-lld --gc-sections`.
The exposed descriptor reached the loadable segment as 24 bytes plus its
strings. The unexposed descriptor and its ID string did not. The same
reference by a dotted symbol name linked on arm64 macOS. Windows targets
and GNU `ld` are untested. The descriptor in the tree is 36 bytes, see
[measured so far](#measured-so-far).

### Reusing existing declarations

| Existing form | Over the runtime | Why |
| --- | --- | --- |
| `watch!` | Read and subscribe, unchanged call sites | The slot is a static with an atomic store. |
| `capabilities!` with a mirror | The operations the mirror binds | Same slot. |
| `swd_parameters!` row | Read and subscribe now, write in stage 2 | `Slot` already holds the active value and revision. |
| `Parameter` with an `Exchange` | Later, with an explicit ID and reader binding | An exchange alone supplies no catalog row. |
| `signals!` | Not available | See below. |
| Catalog-only declaration | Not available | It has no storage. |

### What cannot be transparent

- **`signals!` rows.** The macro never evaluates its right side. The host
  resolves the path through DWARF, including private fields and
  `StaticCell` internals that Rust code outside the owner cannot name. The
  runtime has no address to read. Reading a multi-word field owned by
  another task would also race. Replace the row with a `watch!` at the
  line that computes the value. That costs one slot and one store. The ID
  can stay the same, and the host then has two bindings for it.
- **Exposure.** Linking the runtime exposes nothing. Each ID needs a row
  in `expose!` and a rebuild.
- **Strings in flash.** An exposed ID and unit now load with the image.
  The ELF-only catalog costs nothing. The runtime catalog costs about 50
  bytes per signal (estimate, see [budgets](#budgets-and-how-to-measure-them)).
- **Clock.** A probe poll has a host timestamp. A runtime sample has a
  target time at capture. The same ID gets a second binding with
  another clock. A recording never mixes them in one stream.
- **Coherence.** Values in one subscription set come from one `sample`
  call. That holds only for mirrors published by the task that calls
  `sample`, before the call. A mirror written by an interrupt can be one
  tick newer.
- **Zero.** A slot still starts at zero, and the host still cannot tell
  that from a published zero.
- **Records and procedures.** The first slice has scalars only. A set
  gives several scalars one tick. It does not give them one record type.
- **`swd_parameters!` writes.** The parameter state lives inside
  `swd::Control`. A second request source needs an API change, described
  under [checked writes](#checked-writes-stage-2).

## Core API

One mutable split returns one handle per context. The first build serves
one link. The firmware runtime owns logical messages. A byte-stream adapter
around its `Port` adds framing, while a CAN adapter passes complete messages
directly. The earlier `serve` example uses this byte-stream wrapper.

| Item | Context | Calls |
| --- | --- | --- |
| `Runtime<SETS, QUEUE>` | Startup | `new(&catalog, config)`, `split()` |
| `Sampler` | The control tick | `sample(now_us: u64)` |
| `Port` | One transport context | `receive_message(message, now_us)`, `pending_message()`, `sent()`, `poll(now_us)`, `link_down()` |
| `FramedPort` | USART, USB, RTT | `receive(bytes, now_us)`, `pending()`, `advance(n)`, `poll(now_us)`, `link_down()` |

- `Sampler::sample` applies any pending configuration at a tick boundary.
  For each due set it increments the sequence even if the ring is full.
  It copies the stream ID, sequence, capture time and selected scalar bits
  into a whole record or counts one drop. One wake hook runs after the pass.
- `Port` accepts one complete message at a time. A reserved reply buffer
  prevents samples from consuming response capacity. Between frames, a
  reply normally goes first. A subscription change also needs the
  [cutover rule](#subscriptions). Keep a pending message stable until
  `sent()`, even if the adapter transmits it in fragments.
- `FramedPort` handles partial reads and writes and validates incoming
  frames before dispatch. Skip and count unexpected additional requests
  while a reply is pending. Never overwrite the pending reply.
- `poll(now_us)` runs on a transport timer even when there is no I/O.
  Expiry and `link_down()` disarm sets and invalidate queued messages.
  Check the deadline again before handling input or sending output.
  The sampler checks expiry independently so a stalled task cannot
  keep sampling indefinitely. Reject stale completions from the old
  lease, including a DMA completion that arrives after a new attach.

The MCU-specific parts stay outside: clocks, pins, DMA, interrupts, USB
descriptors, RTT blocks and the choice of executor. Use only `AtomicU32` loads
and stores for shared indices and deadlines. Check that the core builds
without compare-and-swap on Cortex-M0. The `Sampler` and the `Port` each own one side of a
single-producer ring.

Every buffer has a size fixed at build time.

| Storage | Default | Rule when full |
| --- | --- | --- |
| Sample ring | 1,024 B | Drop the new record, count it, keep sampling |
| Subscription sets | 4 sets of up to 32 handles | Refuse the request with `busy` |
| Receive buffer | One frame, 256 B | Discard the oversized frame, count an error |
| Reply buffer | One message, 250 B | Stop taking request bytes until it drains |
| Frame staging | One frame, 256 B | Nothing queues behind it but the ring |

## Logical messages

A logical message is a byte string: one kind byte and a body. It has no
length field, checksum or address. A transport delivers each message
whole or not at all. This is the boundary CAN reuses. CAN supplies its own
identifiers, fragmentation and integrity check and never sees COBS.

- A message is at most 250 bytes. The device reports its own limit, which
  may be lower.
- Integers are little-endian. Values use their natural widths, 1, 2 or
  4 bytes in the first catalog. All kinds and statuses are one byte.
- A request starts with `kind, lease u32, tag u32`. A reply starts with
  `kind | 0x80, lease u32, tag u32, status`. Only a successful reply has
  the body listed below. Tags increase within the lease, starting at 1.
  The host keeps one request in flight per link or CAN node. The target
  discards duplicate or older tags before dispatch, except for an
  identical setup retry before the first command. Never execute a
  delayed write a second time.
- A `SAMPLE` starts with `0xC0, lease u32`, then the body below. It has
  no request tag or status. Reserve `0x40` so no reply can alias it.

| Kind | Name | Request body | Reply body after `status` |
| --- | --- | --- | --- |
| `0x01` | `HELLO` | `version u8` | [Info](#hello-identity-and-sessions) |
| `0x02` | `DESCRIBE` | `first u16` | `first u16`, `count u8`, entries |
| `0x03` | `READ` | `n u8`, `handle u16` × n | `time_us u64`, values |
| `0x04` | `SUBSCRIBE` | `slot u8`, `period u16`, `n u8`, `handle u16` × n | `stream u16`, `previous_next u32`, `cutover_us u64` |
| `0x05` | `UNSUBSCRIBE` | `stream u16` | `previous_next u32`, `cutover_us u64` |
| `0x06` | `PING` | Empty | `time_us u64`, `rx_errors u16`, `n u8`, then `stream u16`, `dropped u32` per active set |
| `0x07` | `WRITE` | Stage 2 | Stage 2 |
| `0x08` | `STATE` | Stage 2 | Stage 2 |
| `0x09` | `TRACE` | `flags u8`, `max u8` | `first u32`, `count u8`, then [records](#task-trace) |
| `0xC0` | `SAMPLE` | `stream u16`, `sequence u32`, `time_us u64`, values | No reply |

| Status | Meaning |
| --- | --- |
| 0 | Done |
| 1 | Unknown kind or protocol version |
| 2 | Malformed body |
| 3 | No session. Send `HELLO` first |
| 4 | Unknown handle |
| 5 | Operation not exposed on this link |
| 6 | Busy: no free set, or a write is pending |
| 7 | Record or reply would exceed the message limit |
| 8 | Over the link budget |
| 9 | Period is zero |

Reject invalid direction bits and reserved `0x40` without dispatch.
Unknown request kinds in `0x09` through `0x7F` other than `0x40` get
status 1. Reject malformed sizes and counts before touching any slot.

### Hello, identity and sessions

The host chooses a fresh nonzero 32-bit lease ID for `HELLO`, echoed
in the reply. This distinguishes stale traffic, without authenticating a
peer. Repeating the same hello during setup returns the same identity.
A different lease receives `busy` until expiry or a confirmed link loss.
Only a fresh `PING` renews the lease. A repeated `HELLO` never extends it.
After accepting a new lease discard previous sample state. The successful
reply is 66 bytes including its 10-byte header.

| Info field | Bytes | Content |
| --- | --- | --- |
| `version` | 1 | Protocol version, 1 |
| `max_message` | 1 | Largest message the device accepts and sends |
| `sets`, `set_handles` | 2 | Subscription limits |
| `queue` | 2 | Sample ring size in bytes |
| `entries` | 2 | Catalog rows |
| `catalog_hash` | 4 | FNV-1a over the encoded entries |
| `tick_us` | 4 | Nominal sampling period, 0 disables subscriptions |
| `tick`, `time_us` | 12 | Control tick count and target time at startup of the lease |
| `boot_id` | 8 | From `verlet.identity-v1`, 0 if none |
| `build_id` | 20 | From `verlet.identity-v1`, zeros if none |

Match the lease and request tag before processing a reply. Check the
lease and stream before decoding values. The lease does not replace
the [full build and boot identities](firmware-identity.md#what-the-user-sees).
Use the same identities that SWD exposes. A board with no identity can
still serve a read-only catalog, but cannot reuse an ELF by guesswork.

A lease is a short-lived correlation ID. Use a fresh random value to
reduce collisions across host restarts. It cannot authorize a write.
A reset erases the lease. Requests other than `HELLO` with no matching
lease return status 3 and never renew a lease. The host retires the
attachment on status 3 for its request, identity change or lease loss.
A new attachment gets a new session ID. Watches do not move by themselves.

### Typed discovery and handles

`DESCRIBE` returns as many whole entries as fit one message, starting at
row `first`. A handle is the index in this link's effective catalog. Keep that
ordered catalog immutable for the lease. Discard all handles on reconnect.
A handle grants nothing. The device checks the operation
against the row and the port mask on every request.

| Entry field | Bytes | Content |
| --- | --- | --- |
| `type` | 1 | 1 `bool`, 2 `u8`, 3 `i8`, 4 `u16`, 5 `i16`, 6 `u32`, 7 `i32`, 8 `f32` |
| `ops` | 1 | Bit 0 read, bit 1 subscribe, bit 2 write |
| `flags` | 1 | Bit 0 signal role, bit 1 parameter role, bit 4 range limits, bit 5 two allowed values |
| `id` | 1 + n | Length, then the ID |
| `unit` | 1 + n | Length, then the unit. Length 0 means none |
| `limits` | 0 or 8 | Two `f32` bit patterns, as in the [`.verlet` limits](firmware-sdk.md#the-verlet-section) |

`motor.speed` as a readable, subscribable `f32` signal in rad/s takes 21
bytes.

```text
08 03 01  0b 6d 6f 74 6f 72 2e 73 70 65 65 64  05 72 61 64 2f 73
```

`motor.kp` with `range = 0.0..=2.0` and unit `A/(rad/s)` takes 30 bytes.
A catalog of 97 signals at 30 bytes each is 2.9 KiB (estimate from the ID
lengths in the tunnel infantry image). At 250 bytes per message, a
13-byte reply prefix leaves room for seven 30-byte entries. The example
takes 14 replies, roughly 0.3 s of serial traffic at 115,200 baud before
turnaround latency. Reject a build if a complete entry, the info reply
or the largest status reply cannot fit the configured message size.
Require forward progress on every nonterminal page.
The host may skip `DESCRIBE` when a nonzero build ID and the
catalog hash match a catalog it has cached.

### Subscriptions

The host maps each rate to a period in `sample` calls. With `tick_us` of
1,000, 100 Hz is a period of 10. A rate that does not divide the tick rate
fails on the host with `invalid_rate`.

- A set holds up to 32 handles at one period. The host chooses a physical
  slot and the device returns a fresh nonzero 16-bit stream ID. Never reuse
  a stream ID in a lease. Refuse another replacement on exhaustion. Start
  a new lease before the request tag wraps.
- Pack equal-rate watches together. Two plots and a recorder at one rate
  share one source. Validate handles, operation masks, sizes and the net
  change in link cost before publishing a new configuration. On refusal
  keep the previous set intact.
- To replace a set, the port fills its inactive configuration, then
  publishes the index with release ordering. The sampler acquires it once
  at the next boundary, preserves the phase for a same-period change and
  acknowledges the switch. The port waits for that acknowledgement before
  reusing the old storage. Never make the tick wait on the port.
- The sampler publishes the old stream's final exclusive sequence alongside
  the switch. Drain its queued records before sending the reply, then send
  the new stream's records. `previous_next` is zero on initial creation.
  Apply the same barrier to `UNSUBSCRIBE`. The host retains the old
  decoder through the reply and continues each surviving watch's sequence.
  On timeout end the session rather than guessing which layout is active.
  Budget a bounded drain or refuse a switch if it cannot finish in time.

### Time, sequence and gaps

A `SAMPLE` carries the actual target microseconds passed to `sample`,
shared by all members. Schedule by the nominal period in tick calls.
An overlong tick shows up in the timestamps. It does not imply a known
number of lost samples.

- Each new stream starts at sequence zero and advances once per due
  observation. Unwrap the 32-bit counter by forward differences. Ignore
  duplicates. A backward clock, ambiguous sequence or invalid payload
  ends the stream. Reject an interval that could hide half the sequence
  space. A three-second lease at 1 kHz is far below that bound.
- A forward jump identifies the exact missing count. Emit a `sample_gap`
  before the next value. Use that next value's timestamp as a conservative
  boundary and say so in the reason. Never invent an observed timestamp
  for a lost frame. Document this convention for the stream producer
  before implementation. The current [gap API](subscriptions.md#incoming-streams)
  assumes the first lost timestamp is known.
- `PING` reports cumulative device drops for diagnostics. It can overtake
  queued samples, so it never advances a watch or attributes a particular
  loss to the device. A final `previous_next` after a drain can settle
  trailing loss. For a trailing gap, include the target cutover time in
  the reply as `cutover_us`. On disconnect without that barrier, report
  an interruption with an unknown tail. Do not count the same loss twice.
- The sampler timestamps a due set once. A one-shot `READ` instead
  timestamps consecutive atomic loads in the port's context using the
  same monotonic timebase. It cannot promise one control tick for all
  values. Use a set for a control-tick snapshot.

### Overload, leases and reconnect

- The control tick never waits. Drop the newest whole observation when
  full. Reserve space for replies independently from the sample ring.
- Supply a cost function and budget per link. Count framed bytes/s on
  byte streams and worst-case bus time/s on [CAN](can.md#bandwidth-budget).
  Include control traffic, fragments and any required padding.
- A matching `PING` renews a lease. Send one every second. Expire after
  three seconds without renewal on the target's monotonic clock. A host
  that receives no valid renewal reply inside that window ends its
  attachment. Treat link loss as immediate expiry. A fresh host may need
  to wait up to three seconds before `HELLO` succeeds.
- Serialize requests. Keep operations and response draining within the
  renewal deadline. Bound the wait by link speed and message cost.
  For example, retry an idempotent read or catalog page once after 500 ms
  with a new tag if the lease allows. Never retry a write automatically.
- Firmware expires the active lease even when the reader stalls. Use
  a wrapping 32-bit monotonic deadline with bounded comparison on MCUs
  without 64-bit atomics. Recheck before publishing a reconfiguration.

### Task trace

A board that profiles its tasks answers `TRACE` with scheduler events and
task labels. The host asks for each batch. The board never sends a record
unasked, so a host that stops asking costs the link nothing.

- **Request.** `flags` bit 0 asks for the label of every known task
  before the events. The other bits are zero. `max` bounds the records
  of the reply.
- **Reply.** `first` counts the records of all earlier replies, modulo
  2^32, across leases. A host that sees a later `first` than it expects
  missed that many records in a reply that never arrived. `count` records
  follow, in the encoding of `verlet_trace::wire`. A reply is one message,
  at most 235 bytes of records. `count` zero means nothing is queued or
  the link has no room now.
- **Rate.** The port gives trace the sample budget no set has subscribed
  and half of the reserve, which is an eighth of the budget. On an 8N1
  line at 921,600 baud that is 82,944 bytes per second with no
  subscription and 9,216 with a full budget. The allowance covers the
  whole frame, never accumulates beyond one frame and is unlimited for
  `Link::UNMETERED`. Samples within the budget keep their room.
- **Loss.** The profiler ring overwrites its oldest events and reports
  them as one `Lost` event with the count. The host adds a `Lost` event
  for the records of a missing reply and asks for the labels again.
- **Labels.** A task record follows the `Spawn` event of its task. A
  label that changes while the task runs comes before the next event.
  The profiler sends up to 37 bytes of the UTF-8 name so the record
  fits even the smallest message with both period and deadline present.
- **Time.** Event times share the clock of the samples. Events from
  before the firmware started that clock carry time zero.
- **Compatibility.** Firmware without the `trace` feature answers status
  1, as every earlier version does. Firmware with the feature and no
  profiler answers status 5. `HELLO` is unchanged, so an older host
  attaches as before. The host reports both statuses as
  `trace_unsupported`.

`Session::drain_trace(limit)` returns up to `limit` records, at most 512,
and makes one request per message. `Session::rewind_trace` makes the next
call start with every label, for a reader that starts on a session
another reader has drained. One reader per session takes the records.

## Byte-stream framing

USART, USB bulk and RTT carry the same frames.

```text
frame = COBS(message ‖ crc16) ‖ 0x00
```

- The CRC is CRC-16/IBM-3740: polynomial `0x1021`, initial value `0xFFFF`,
  no reflection, appended low byte first. The check value for `123456789`
  is `0x29B1`.
- COBS removes every zero byte, so `0x00` appears only between frames.
  The input including CRC is at most 252 bytes. No run reaches
  254 bytes, so each zero is replaced by a code and only one extra code
  is needed. Total overhead is four bytes including CRC and delimiter.
- A receiver that joins mid-stream discards bytes up to the first `0x00`.
  Prefix each `HELLO` and its reply with an extra delimiter to recover
  even when the port stays open across a reset. Ignore empty frames.
- A frame with a bad code, a bad CRC or more than 253 encoded bytes before the delimiter is
  dropped and counted. No frame is acknowledged or resent at this layer.

| Fault | What the receiver does | What the host concludes |
| --- | --- | --- |
| Corrupted or lost byte in a sample | Drops that frame, at most the next one too | A gap from the sequence jump |
| Corrupted reply | Drops it | Timeout. Repeat a read. Report `outcome_unknown` for a write |
| Corrupted request | Drops it | Same as a lost reply |
| Host attaches mid-frame | Resynchronizes at the next delimiter | Nothing. `HELLO` starts clean |
| Garbage on an idle line | Drops frames that fail the CRC | Counted in `rx_errors` |

Examples below use lease `0x12345678`. The wire rows exclude the
extra synchronization delimiter. These are design vectors, pending comparison
against a Rust implementation.

`HELLO` with request tag 1 and version 1.

```text
message  01 78 56 34 12 01 00 00 00 01
wire     07 01 78 56 34 12 01 01 01 04 01 08 f4 00
```

`SUBSCRIBE` with tag 8 for slot 0, period 10 and handles 5 and 6.

```text
message  04 78 56 34 12 08 00 00 00 00 0a 00 02 05 00 06 00
wire     07 04 78 56 34 12 08 01 01 01 02 0a 03 02 05 02 06 03 56 4e 00
```

`SAMPLE` for stream 1 at sequence 0 and 4,200,000 µs, with `8.0` and `1.5`.

```text
message  c0 78 56 34 12 01 00 00 00 00 00 40 16 40 00 00 00 00 00 00 00 00 41 00 00 c0 3f
wire     07 c0 78 56 34 12 01 01 01 01 01 04 40 16 40 01 01 01 01 01 01 01 02 41 01 05 c0 3f 9d 53 00
```

### Throughput

The sample header costs 19 bytes (1 + 4 + 2 + 4 + 8). For n `f32`
values the byte stream carries `23 + 4n` bytes. Rates use decimal kB.
These are payload calculations before transport scheduling and control
traffic. Grouping several values at the same rate amortizes the header.

| Subscription | Wire bytes per sample | At 100 Hz | At 1 kHz |
| --- | ---: | ---: | ---: |
| 1 value | 27 | 2.7 kB/s | 27 kB/s |
| 8 values | 55 | 5.5 kB/s | 55 kB/s |
| 32 values | 151 | 15.1 kB/s | 151 kB/s |
| 97 values in 4 sets | 480 | 48 kB/s | 480 kB/s |

At 8N1 each byte takes ten bits. Reserve at least 20% of the line for
requests, replies and headroom. Check the actual control load separately.

| Baud | 80% of line capacity | Example that fits by byte count |
| --- | ---: | --- |
| 115,200 | 9,216 B/s | 8 values at 100 Hz |
| 921,600 | 73,728 B/s | 8 values at 1 kHz, or 97 values at 100 Hz |
| 2,000,000 | 160,000 B/s | 32 values at 1 kHz |

USB and RTT need measured budgets. Start USB tests at 64 kB/s with
vision traffic running. For [RTT](#rtt-on-the-probe-verlet-already-owns),
start with one scalar at 1 kHz. Do not promise these rates on hardware.

## Checked writes (stage 2)

Reads ship first. Writes use what the SDK already has.

- `STATE` takes a catalog handle (`u16`) and returns `boot u64`,
  `bits u32`, `revision u32` and `tick u32` from a consistent snapshot.
  Read it in the control context or use an explicit snapshot handoff.
  Independent loads of the slot and revision do not guarantee consistency.
- `WRITE` takes `handle u16`, `expect u32`, `bits u32` and `boot u64`.
  Including kind, lease and 32-bit tag this is 27 logical bytes.
  Resolve the catalog handle to its local exchange index. Never use
  the wire handle as an unchecked array index. Pass the tag through
  as the SDK request ID.
- Check the active lease, effective write permission and full nonzero
  boot ID. Check them again alongside the expected revision at the
  control tick before installation. Keep the expected boot and lease with the pending
  request until it is consumed. A queued request cannot cross a reset
  or be assigned to a new owner.
- Only one write may be pending. A successful protocol reply carries
  `outcome u8` followed by the same fields as `STATE`. Outcomes 1 to 6
  use the SDK codes and 7 means stale boot. Reserve space for the reply.
- A missing reply after possible submission is `outcome_unknown`. Never
  resubmit automatically. A fresh `STATE` reports current state and cannot
  prove which writer produced it. Preserve confirmed acknowledgements
  separately from readback failures. Record the attempt and outcome in
  the session write journal. A control tick number is not microseconds.

One change to existing code is needed. `swd::Control` and
`swd::BootControl` own their parameters and take requests only from the
SWD mailbox. They gain a second source: an `Exchange` they service after
the mailbox on each tick, through the same decision code. Both transports
then advance one revision per parameter, and the `Slot` shows it to both.
An image using `Parameter` and `Exchange` directly still needs the lease
and boot checks before the control tick services a runtime request.

## Embassy integration

`verlet-embassy` is a separate crate. `verlet-firmware` gains no
dependency and no feature for it.

| Piece | Built on | Checked in |
| --- | --- | --- |
| `Notify` | `embassy_sync::signal::Signal` and its `signal` and `wait` | `embassy-sync` 0.8.0 |
| `serve(port, rx, tx, notify)` | `embedded_io_async::{Read, Write}` | `embedded-io-async` 0.7.0, implemented by `RingBufferedUartRx`, `UartTx` and `BufferedUart` in `embassy-stm32` 0.6.0 |
| Proposed `usb::serve` | `EndpointOut::read`, `EndpointIn::write`, `wait_enabled` | `embassy-usb-driver` 0.2.2 |
| Proposed `rtt::serve` | `UpChannel::write`, `DownChannel::read` | `rtt-target` 0.6.2 |

**Wake.** `Config::wake` is `fn()`. The Embassy glue passes a function
that signals a static `Notify`. `Sampler::sample` calls it after it queues
a record. `Signal::signal` takes a critical section and wakes one task.

**Structure.** `serve` takes a `FramedPort` and runs receive, transmit and a lease timer in one task. The receive loop
awaits `rx.read`, then calls `port.receive` and signals. The transmit loop
copies `port.pending()` into a local buffer, calls `port.advance`, then
repeats `tx.write` until the driver accepts the whole chunk. With nothing pending it awaits the signal. The port
sits in a `RefCell` that is never borrowed across an await.

**Buffering.** The glue adds one transmit copy buffer (up to 259 B for USART) and the driver's own receive ring. For
`RingBufferedUartRx` that is a DMA buffer of 256 B, which holds 2.7 ms at
921,600 baud. A delayed task or a noisy peer can overrun it. Count overruns, discard partial frames and resynchronize at a delimiter.

**Backpressure.** Transmit awaits the driver independently of receive and lease expiry. While it waits, records collect in the sample ring. When the ring
is full the sampler drops and counts. Nothing propagates back to the
control task. An ordinary reply waits behind any frame already in progress. Set changes also drain the preceding generation.

**Cancellation.** No loop wraps an I/O future in `select`, so the glue
does not depend on a driver's read being safe to cancel. If the driver errors or the task exits,
discard partial output, call `link_down()` and reset the framing state.
Check the specific driver's cancellation contract before reusing a DMA
buffer. Restart with a delimiter and a new lease.

**Priority.** Run the link task at or below the priority of the control
task. Its work per wake is bounded: one receive chunk and one frame.

## USART

Use a DMA receive ring and DMA transmit. On the DM-MC02 the DMA buffers
belong in the board's non-cacheable DMA windows, as the BSP already does
for its other ports.

- 8N1, no flow control. The host is the only requester and the lease
  stops a stream nobody reads.
- Baud is fixed at build time. The CLI takes `--baud`. The default is
  921,600. Select 115,200 explicitly for lower-speed tests.
- On a reported break, framing error or overrun, count the error and discard input up to the next delimiter.
- The sample budget should be 80% of baud ÷ 10. The device refuses a
  subscription beyond it instead of filling the ring.

## USB beside the vision link and a future updater

### The stack today

Fleet gimbal boards run `embassy-usb` on `USB_OTG_HS` with its internal
full-speed PHY. The device descriptor has class `0xFF`. It has one vendor
interface with one bulk IN and one bulk OUT endpoint of 64 bytes. The
vision PC matches the VID, PID and `device_release` and treats one packet
as one message. The proposal assumes the updater must work independently of the application.

### Proposal

Add a second vendor interface for Verlet to the same device.

```rust
let (verlet_tx, verlet_rx) = {
    let mut function = builder.function(0xFF, VERLET_SUBCLASS, 1);
    let mut interface = function.interface();
    let mut setting = interface.alt_setting(0xFF, VERLET_SUBCLASS, 1, None);
    (setting.endpoint_bulk_in(None, 64), setting.endpoint_bulk_out(None, 64))
};
spawner.spawn(verlet_usb(port, verlet_rx, verlet_tx).unwrap());
```

- The vision interface stays interface 0 with its endpoints, descriptor
  fields and tasks unchanged. Verlet is interface 1.
- The host finds Verlet by the interface class, subclass and protocol, on
  any VID and PID. It claims only that interface. `nusb` 0.2, already in
  the lockfile, claims single interfaces.
- The bulk pipes carry the byte-stream frames unchanged. USB already
  checks each packet, so the CRC is redundant there. Keeping one codec for
  three transports is worth 2 bytes per frame.
- A USB reset or a disabled endpoint calls `port.link_down()`. The task
  then awaits `wait_enabled` again.
- Endpoints: the H7 `USB_OTG_HS` has 9, counting endpoint 0, in
  `embassy-stm32` 0.6.0. Vision uses one IN and one OUT. Verlet takes one
  more of each.
- Interfaces: `embassy-usb` 0.6.0 allows 4 by default. Vision, Verlet and
  a DFU runtime interface make 3.
- Receive buffers: the BSP passes 256 bytes to the driver. Endpoint 0 and
  two OUT endpoints of 64 bytes use 192.
- Each IN endpoint has its own transmit FIFO, so a stalled Verlet reader
  cannot block a vision packet inside the device. Both share the bus and
  the interrupt. The link budget caps Verlet's share. Start at 64 kB/s
  and raise it after measuring vision latency.

A CDC-ACM serial port would need no host driver work. It costs a second
interface, an interrupt endpoint and an interface association, and it
changes the device descriptor the vision PC sees. Check that adding the vendor interface preserves vision enumeration on each OS.

### The updater

- The runtime protocol has no flash, reset or bootloader message.
  [Board control](board-control.md) programs flash over a separate SWD probe.
- A bootloader must enumerate and recover with no application and no
  Verlet catalog. It owns its own USB descriptors.
- `embassy-usb` 0.6.0 ships a DFU class with a runtime mode and a
  bootloader mode. A DFU runtime interface in the application needs no
  endpoint. On detach the application resets. The Verlet link drops and
  the host ends the session. The new image reports a new build ID.
- The identity block copies the build ID of the running image, so a
  second slot holding another image cannot confuse it. This is the
  [existing rule](firmware-identity.md#publish-the-running-identity).
- `.verlet` stays non-loadable and outside the update image. The exposed
  catalog is loadable and counts against the 384 KiB slot.

## RTT on the probe Verlet already owns

On a 32-bit target, RTT here means the SEGGER control block layout that `rtt-target` writes:
a 24-byte header with the ID `SEGGER RTT`, then 24 bytes per channel with
the buffer pointer, size, write offset and read offset.

### Firmware

A firmware using `rtt_init_defmt!` already has up channel 0 for logs.
For a future bidirectional runtime, replace it with `rtt_init!` and add one
channel in each direction.

```rust
let channels = rtt_target::rtt_init! {
    up: {
        0: { size: 1024, mode: ChannelMode::NoBlockSkip, name: "defmt" }
        1: { size: 1024, mode: ChannelMode::NoBlockTrim, name: "verlet" }
    }
    down: {
        0: { size: 128, name: "verlet" }
    }
};
rtt_target::set_defmt_channel(channels.up.0);
```

- `NoBlockTrim` writes what fits and returns the count. The glue advances
  the port by that count. The rest stays in the port, and the sample ring
  absorbs or counts the backlog. Nothing blocks.
- Nothing wakes the firmware when the host writes the down channel. The
  glue polls it every 2 ms and after each wake. A superloop polls it once
  per pass.
- The block and buffers must sit in memory the probe sees without the
  data cache. Fleet statics are in DTCM, which is never cached. Elsewhere
  use the `section` and `section_cb` options of `rtt_init!`.
- The up buffer adds to the sample ring as storage. With a 1,024-byte up
  buffer the ring can shrink to 512 bytes.

### Host

The [console](guide.md#read-an-rtt-console) uses the existing probe worker.
The pinned probe-rs 0.32.0 RTT API takes a `&mut Core`. Verlet can attach
through [MEM-AP without a core](probe-rs.md#breakpoint-preservation), so
[its ring reader](../crates/verlet-core/src/probe/rtt.rs) uses probe-rs
for memory transfers and manages the cursors itself.

1. Resolve `_SEGGER_RTT` from the ELF or supply an explicit address. Use
   `verlet rtt`, `attach --rtt` or [enable RTT on desktop](desktop.md#read-an-rtt-console)
   to allow cursor stores. The desktop starts reading when you choose **Start**.
2. Check the signature, channel counts, descriptor span, selected buffer
   and offsets against the chip's writable RAM. Channel 0 combines header
   and descriptor in one block read. A name pointer is never dereferenced.
3. Copy up to 512 bytes in one contiguous read or two across wraparound.
   Recheck the descriptor, unread extent and any monitored boot identity.
   Flush one aligned store to the read offset. Never retry an uncertain store.
4. Serve other readers from [bounded history](daemon.md). Each drain uses
   one request turn, alternating with due RAM polls. Empty console polls wait
   5 ms. No background drain runs without readers.

The console leaves flags and down channels unchanged. For the proposed
runtime, add a down-channel turn that validates offsets, writes request
bytes and then publishes the write offset. Keep partial requests pending
across turns. A 128-byte down ring holds only 127 usable bytes.

For example, a 512-byte drain at 100 turns/s has a payload ceiling of 51.2 kB/s.
That is the scheduling limit before transfers, offset reads, wraparound
and polling. The [earlier measurements](swd-performance.md) used different
transfer sizes. Measure the complete turn on each probe. Eight `f32`
values at 1 kHz need 55 kB/s, so they cannot fit that schedule. A faster
drain must still leave room for shared SWD work.

## Host boundary

The host keeps its split: providers describe, the session owns policy, the
driver owns I/O.

| Layer | Change |
| --- | --- |
| `verlet-core` driver | A link driver owns one byte pipe: a serial port, a claimed USB interface or the RTT turns of a probe worker. It frames, matches tags, keeps the lease and reconnects nothing by itself. |
| `verlet-core` provider | A runtime provider turns entries into capabilities with a `runtime` source. Expose a binding per operation. Only subscribe has a subscription spec, with acquisition `stream` and clock `target`. It pushes samples and gaps through the existing stream producer. |
| `verlet-core` types | `Source::Runtime` identifies the provider. Use `Device::SerialAdapter` with `Interface::Serial` and `Transport::Uart`, or `Device::Usb` with `Interface::Vendor` and `Transport::UsbBulk`. RTT shares the probe, debug interface and SWD transport. Select RTT on the binding. |
| Codec | The message codec and framing are plain functions over byte slices. They build for `wasm32-unknown-unknown` and for firmware tests. |
| CLI | `--serial <path> --baud <n>`, `--usb <vid:pid[:serial]>`, and `--rtt` beside `--probe`. Enable commands backed by the negotiated operations. |
| Daemon | `Attach` gains a link target next to mock and probe. Extend status for link diagnostics and identity. Check compatibility with older daemon builds before opening a link. Samples and gaps are the existing `verlet.v1` messages. |
| Desktop | The connection dialog gains serial and USB kinds. With no ELF it shows the board's catalog. Identity status shows the build and boot the board reported. |
| Web | The `verlet serve` gateway forwards the session unchanged and stays read-only. Direct WebSerial or WebUSB needs the codec in the page and is a later step. |
| MCP | `session_status`, `session_list_signals`, `session_read` and `session_sample` work unchanged and stay read-only. |
| Recording | A stream records binding `runtime`, acquisition `stream` and clock `target`. The origin gains the link kind and the reported build and boot IDs. The MCAP profile stays `verlet.v1`. |
| Replay | No change. Replay needs neither the ELF nor the board. |

- **Two bindings for one ID.** A probe session with `--rtt` has a memory
  binding and a runtime binding for an exposed mirror. Resolution keeps
  its declaration order, memory first, so existing commands behave as
  before. `--binding runtime` or a required target clock selects the
  stream.
- **Rates.** Cap the advertised rate at the lower of the tick rate and the
  host limit of 1,000 Hz. Accept only exact divisors of the tick rate.
- **One session per link.** The driver owns the port exclusively. The
  daemon is what lets several clients share it.
- **Loss of the link.** A serial read error, a USB disconnect or status 3
  closes the session. Reconnect explicitly, as for a probe.

## Budgets and how to measure them

The [Fleet H7 targets](firmware.md#fleet-h7-acceptance-targets) are at
most 32 KiB of added flash, 4 KiB of static RAM, under 10 µs per 1 ms tick
and an image inside the 384 KiB slot. Every number below is an estimate
unless marked measured.

| Flash | Estimate |
| --- | ---: |
| Runtime core: request handler, sets, sampler, ring | 3.5 KiB |
| COBS and CRC-16 codec | 0.5 KiB |
| Catalog, 97 signals at about 50 B | 5 KiB |
| Embassy glue for one transport | 1 KiB |
| USART driver, if the image has none | 4 KiB |
| Second USB interface on an existing stack | 1 KiB |
| Total with USART and USB | 15 KiB |

The initial codec estimate comes from an earlier scratch build: 236 B for encode and 280 B
for decode with the CRC inlined, on `thumbv7em-none-eabihf` at
`opt-level = "s"`. The earlier estimate for the existing parameter exchange is 864 B.

| Static RAM | Estimate |
| --- | ---: |
| Sample ring | 1,024 B |
| 4 sets, two configurations of 32 handles each | 600 B |
| Receive, reply and staging buffers | 762 B |
| Counters, lease, stream IDs, selectors and cutover state | 128 B |
| Embassy task state and transmit copy | 400 B |
| USART DMA receive ring | 256 B |
| Total over USART | 3,170 B (3.1 KiB) |

Over RTT a 1,024-byte up buffer, a 128-byte down buffer and a 96-byte
control block replace the DMA ring, and the sample ring shrinks to 512 B.
That totals about 3.6 KiB. A 2,048-byte up buffer would total 4.6 KiB and
exceed the target.

| Tick work | Estimate |
| --- | ---: |
| No set armed | Check for pending commands and active sets. Measure the idle path |
| Per due set | 40 cycles |
| Per value | 12 cycles |
| 4 sets of 32 values | 1,696 cycles before wakeup, about 4.2 µs at an assumed 400 MHz |
| Wake hook | 100 cycles |

The cycle counts are guesses from the instruction count of a load, a
store and a ring index update with data in DTCM. They exclude timestamp and
lease work, cache effects and interrupt latency. Verify the full cost.
The RAM estimate covers one link and excludes a second writer queue,
CAN reassembly and concurrent links. Re-budget before enabling those.

### Measurement plan

1. **Flash.** Build the tunnel infantry chassis with the runtime off and
   on, same compiler and profile. Sum the file sizes of loadable segments
   per region, including the `.data` load image. The DM-MC02 linker script
   already fails the link past 384 KiB. Add offline fixtures to
   `verlet-firmware` for the core alone, as the SDK does for mirrors and
   parameters, and assert the difference in a test.
2. **RAM.** Sum `.data`, `.bss` and `.uninit` symbols that the feature
   adds, from the linker map. Assert `size_of::<Runtime<4, 1024>>()` at
   build time, as the motor example does for `Exchange`. Paint the stack
   and report the high-water mark separately.
3. **Tick time.** Read the DWT cycle counter around `sample` and publish
   the maximum with `watch!`. Keep the H723 bench counters `missed` and
   `max_gap_us` running. Record at three loads: idle, 97 signals at
   100 Hz, 4 full sets at 1 kHz. Use a synthetic drain for rates beyond
   the physical link budget.
4. **Stalled host.** First stall a reader for less than the lease and compare
   actual loss with sequence gaps. Then stall for 10 s and verify expiry,
   bounded memory and the tick deadline under both loads.
5. **Vision traffic.** On a gimbal board, compare vision packet latency
   and loss with the Verlet interface idle and at its budget.
6. **Throughput.** For each link, raise the rate until the host reports
   gaps. Record the last clean rate, the bytes per second and the probe
   or baud setting beside the table in this document.

Record the exposed operations, rates, set sizes and queue depths with
every result, as the targets require.

## Tradeoffs

| Choice | Gain | Cost |
| --- | --- | --- |
| Scalars with existing storage only | No new declaration form, small first slice | `signals!` rows need a `watch!`. No records |
| One `expose!` list resolved by linker symbol | Typed, reviewable, zero flash for unexposed IDs | Depends on symbol names and section garbage collection per linker |
| Measured time and sequence | Preserves jitter and distinguishes it from missing records | 19 header bytes. A single f32 needs four Classic CAN frames |
| Drop the newest record | Lock-free single producer, one clean gap | The latest values are the ones lost |
| COBS and CRC on every byte stream | One codec, resync after any fault | 2 redundant bytes per frame on USB and RTT |
| One request in flight | One reply buffer, simple recovery | A slow reply delays the next request |
| Lease by `PING` | A dead host stops costing the board | One 13-byte serial frame and its reply per second |
| Vendor USB interface | Vision descriptor untouched, 2 endpoints | The host needs a USB library. Windows needs driver binding |
| Own RTT reader | Keeps MEM-AP attach, no halt | Verlet maintains ring access that probe-rs already has |
| Reads before writes | Ships without touching `swd::Control` | Tuning over a cable waits for stage 2 |
| Poll-based core, separate Embassy crate | Works in a superloop and with any executor | One more crate to version |

## Staged acceptance tests

### Without hardware

The SDK already builds for the host. These tests link the firmware
runtime and the host driver through an in-memory byte pipe.

1. **Codec.** Round-trip every message kind. Check the three byte
   examples above. Feed every single-byte corruption and truncation of a
   frame. Check validation, recovery and absence of panics. A CRC is
   an error check, not proof against all corruptions.
2. **Resync.** Start decoding at every offset of a three-frame stream.
   The decoder yields only whole valid frames.
3. **Discovery.** Attach with no ELF. The catalog equals the `.verlet`
   rows of the same build for every exposed ID: type, unit, roles,
   operations and limits.
4. **Exposure.** Request each operation that `expose!` omits and each
   handle past the table. Require status 5 or 4 and no slot access. With
   the port mask set to read, require status 5 for `SUBSCRIBE`.
5. **Zero cost.** Compare offline Arm fixtures with no runtime, with the
   runtime and an empty `expose!`, and with one row. An unexposed
   declaration adds no loadable byte.
6. **Sharing.** Two watches on one ID at one rate arm one set with one
   handle. Dropping one leaves the other running with no gap.
7. **Replace.** Add a second ID to a running set. The original watch keeps
   its sequence and sampling phase across the change.
8. **Overload.** Stop draining the pipe. `sample` keeps returning. After
   draining resumes within the lease, the host reports the missing
   sequence range once. The device counter agrees in this isolated test.
9. **Wire loss.** Delete a sample, duplicate another and interrupt a
   fragmented message. Verify gap counts and actual timestamps across
   sequence wrap. Let a `PING` overtake queued samples and require no
   false gap. Exercise more than 16 rapid set changes with delayed replies.
10. **Lease.** Stop renewal with TX stalled, then with the sampler idle.
    After 3 s require disarm, no stale samples and a fresh `HELLO`.
11. **Reset.** Recreate the runtime with a new boot ID mid-watch. Every
    watch ends with one terminal error. No sample from the old session
    appears in the new one.
12. **Identity.** Attach with a matching ELF, a mismatched ELF and none.
    Check the three outcomes of the discovery table.
13. **Daemon and recording.** Watch and record through `verletd` over the
    pipe. Replay the file with no pipe. Compare values, target times and gaps.
14. **RTT.** Run the ring reader against a simulated control block in
    the fake probe memory. Include a wrapped buffer, a full buffer and an
    invalid block.
15. **Stage 2.** Run every `Reject`, two boot IDs that differ only in the
    upper word, an expired lease, a lost reply and a
    reset during a write. The host results match the
    [existing codes](failures.md#rust-api). An SWD write and a link write
    to one parameter each see the other's revision.

### On hardware

Run on the H723 bench image first, then on a Fleet board.

1. **USART.** Read and watch over a USB serial adapter at 115,200 and
   921,600 baud. Unplug and replug the adapter during a watch.
2. **Budgets.** Run the measurement plan and record the six results.
3. **USB.** Enumerate with the vision interface present. Run the vision
   PC and Verlet together. Check that the vision PC still accepts the
   device and that a stalled Verlet reader changes no vision timing.
4. **RTT.** Emit numbered defmt frames while a 1 kHz RAM watch and the
   identity check run on the same probe. Measure missing frames, late polls
   and throughput at 4 and 10 MHz SWD, then at 1 MHz and 400 kHz. Confirm
   the core never halts. Test reset, reconnect and two console readers.
5. **Coherence.** Publish a tick counter and a value derived from it in
   one set. Every sample must agree, which the
   [SWD block read could not guarantee](swd-performance.md#timing-and-consistency).
6. **Reset.** Reset the board during a watch on each transport.
7. **Stage 2.** Tune one gain over USART while a probe watches the slot.

#### Raw serial console testing backlog

- [ ] Send numbered lines through a UART adapter at 115200 and 921600 baud.
  [Attach a raw console](guide.md#read-a-raw-serial-console), join from the
  desktop and compare both readers with the source. Check the host TX pin
  for unexpected bytes and note any reset on open.
- [ ] Repeat with a USB CDC port. Unplug during capture and reconnect.
  Verify a fresh attachment starts with an empty host history.

#### UART task trace testing backlog

The virtual serial tests exercise the firmware budget. They cannot measure
UART timing, DMA overruns or the effect of profiling on the control loop.
Use the [H723 USART example](../crates/verlet-embassy/examples/h723-usart/README.md)
with a USB serial adapter. The example starts at the base of flash and
would overwrite a resident bootloader.

- [ ] At 921,600 baud, watch `loop.period` at 100 Hz for 30 seconds with
  profiling off. Repeat with `--features profile` and the desktop's
  **Tasks** reader running. Compare median and worst tick intervals,
  watch gaps and the three `telemetry.rx` counters.
- [ ] Stop the desktop reader, keep the watch running and
  [capture a task trace](guide.md#capture-an-embassy-task-trace) with the CLI.
  Check that replay shows the `control` task, the muted link task stays
  hidden and the recorded loss count matches the CLI summary.
- [ ] Rebuild with `BAUD` set to 115,200 and match the host rate.
  Under overload, check that the watch continues and the timeline marks
  dropped events. Record the delivered event rate and loss count.
- [ ] Unplug the adapter during capture. Verify the partial MCAP opens
  with a disconnect diagnostic. Reconnect and start a new capture.

## Implementation order

1. Link a host and a firmware instance in memory. Boot without an ELF,
   share a typed watch, force drops and resets, then replay the capture.
   This exercises the [same logical messages on CAN](can.md#layers).
2. The CLI, daemon and desktop share a virtual serial board in tests.
   Next, exercise the [Embassy example](../crates/verlet-embassy/examples/h723-usart/README.md)
   on an H7 and measure rates, losses and tick timing over a real UART.
3. Add USB alongside vision and RTT through the existing probe owner.
   Validate USB enumeration and RTT memory access before enabling them
   on a real board. Add checked writes after the read path survives
   disconnects and the full boot and lease checks are covered.
4. Consider active CAN only with a tested [bus plan](can.md#bandwidth-budget).
   An in-robot bridge would need a routing envelope beyond version 1.

## Decisions needing input

- Before the first hardware test, choose a spare USART, DMA channels and
  an adapter that supports the proposed baud rate. No board is needed
  for the first in-memory slice.
- Before USB, confirm interface identity, host binding on Windows and
  whether the vision application tolerates a composite device. Verify
  that the bootloader can recover without this application.
- Before bidirectional RTT, decide how to authorize down-channel writes.
- Before shipping both SWD and cable tuning, decide which link may write
  on each product. Both must use the same revision and decision path.

## Source references

These are the versions and source locations used for this proposal.

| Claim | Source |
| --- | --- |
| `Builder::new`, `function`, `interface`, `alt_setting`, `endpoint_bulk_in`, `endpoint_bulk_out`, MS OS descriptor builders, DFU class modules | `embassy-usb` 0.6.0, `src/builder.rs`, `src/msos.rs`, `src/class/dfu` |
| Default of 4 interfaces and 4 handlers | `embassy-usb` 0.6.0, `build.rs` |
| 9 endpoints and 1,024 FIFO words for `USB_OTG_HS` on H7 | `embassy-stm32` 0.6.0, `src/usb/otg.rs` |
| OUT packet buffers come from one caller buffer, per endpoint | `embassy-usb-synopsys-otg` 0.3.3, `src/lib.rs` |
| `EndpointOut::read`, `EndpointIn::write`, `wait_enabled` | `embassy-usb-driver` 0.2.2 |
| `RingBufferedUartRx`, `into_ring_buffered`, `embedded_io_async` impls | `embassy-stm32` 0.6.0, `src/usart` |
| `Signal::signal`, `try_take`, `Pipe::try_write` returning a partial count | `embassy-sync` 0.8.0 |
| `rtt_init!` syntax, `ChannelMode`, `_SEGGER_RTT`, header and channel layout, `section` options | `rtt-target` 0.6.2, `src/init.rs`, `src/rtt.rs`, `src/lib.rs` |
| `Rtt::attach`, `attach_region`, `attach_at` and channel I/O take `&mut Core` | probe-rs fork at `7f433c5`, `probe-rs/src/rtt.rs`, `rtt/channel.rs` |
| Fleet's USB interface, RTT setup, tick and 384 KiB cap | `fleet-2027` at `5837bf0c`: gimbal `usb.rs`, `vision-link`, `dm-mc02` |
| 97 signals and 20 parameters on the tunnel infantry chassis | `fleet-2027-verlet` at `1d81b41f`, chassis board README |

Windows composite driver binding and real USB throughput remain unverified.
