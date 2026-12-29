# CAN inspection and Verlet over CAN

Use a [Damiao USB2FDCAN](#damiao-usb2fdcan) to capture traffic directly,
or use SWD to inspect [frames that firmware records in RAM](#frames-recorded-by-firmware).
The [frame model, decoder, ring and recording APIs](#stage-1-status)
also work with a virtual bus.

Everything else below is a design proposal unless a sentence says it exists.
The proposal covers two use cases in order.

1. **Passive inspection.** Capture, filter, decode and record the traffic
   of an existing bus. Target firmware stays unchanged.
2. **Verlet over CAN.** Instrumented nodes serve their
   [capability catalog](capabilities.md) over the bus they already use.

The [firmware runtime](firmware-runtime.md) defines logical messages for
all links. Only the second use case needs it. The first can ship on its own.

## What exists today

- The [host runtime](runtime.md) attaches a mock, serial port or SWD probe. One worker
  owns one open interface and serves every client.
- The [daemon](daemon.md) shares an attachment between the CLI, desktop,
  [web gateway and MCP adapter](serve.md). The web gateway excludes CAN observer reads.
- [Recordings](recording.md) are MCAP files with profile `verlet.v1`. Each
  subscription is a channel of typed samples and gaps.
- A watch requests a rate from 1 to 1000 Hz. A binding is `poll` or `stream`
  and names the `host` or `target` clock.
- The firmware crate has an [`exchange`](firmware-sdk.md#carry-requests-over-your-own-transport)
  for checked scalar writes over an application's own transport, "over USB or
  CAN for example". The host has no binding for it.
- [capabilities.md](capabilities.md) names "a frozen CAN capture" as an
  example of the trace role. Nothing implements it.
- `nusb` 0.2.9 is already in `Cargo.lock` through probe-rs.
- The [`verlet-can`](../crates/verlet-can/src/lib.rs) crate holds frames, a
  bounded capture ring, a virtual bus and the frame decoder. It can open
  the Damiao helper for captures and fixed bench transmissions.
- [`verlet-recording`](../crates/verlet-recording/src/can.rs) writes and
  reads one `/verlet/can/<bus>` channel per bus. Use `verlet can replay` for raw bus files.
- `verlet-core` and the daemon read the
  [CAN observers of an attached image](#frames-recorded-by-firmware) through
  a debug probe. The desktop, CLI and session MCP adapter share these histories.

## Damiao USB2FDCAN

[Install the SDK helper](../tools/damiao/README.md) on the USB host.
Connect one single-channel adapter. List its selector and current timing
before enabling it. Use the exact selector and the rates of your bus.

```sh
verlet can adapters --json
verlet can dump "$adapter" --read-only --bitrate 1000000 --duration-ms 5000 \
  --jsonl --output bus.mcap
verlet can replay bus.mcap --jsonl
```

For CAN FD add `--data-bitrate 2000000` if the adapter and bus use a
2 Mbit/s data phase. Omitting the option requires Classic CAN. The command
refuses a mismatch and never changes the adapter's saved timing. The
[remote CLI](guide.md#use-a-remote-probe-over-ssh) runs the same commands
and stores captures on the USB host.

**The adapter can acknowledge frames and send error flags.** The SDK
has no confirmed silent mode. Without `--read-only`, the command returns
`listen_only_unsupported` before opening hardware. Verify the bus rate first.
Capture and replay never send data frames.

A capture lasts 1 to 60,000 ms. The default is five seconds. The CLI owns
the adapter directly for that interval. Other Verlet processes on the host
cannot open it as the same user. This path does not attach a daemon session.
Use Ctrl-C to end a local capture early.

JSON Lines starts with bus metadata. Each event carries its sequence and
host time in microseconds. SDK timestamps have unverified units. The final
summary separates received frames, echoes, send completions, bus errors,
backend queue losses and display cursor losses. The SDK supplies no reliable
device drop counter. A quiet bus yields zero events. Raw MCAP stores the bus
settings and events. Use the command status to detect an interrupted driver
or incomplete recording.

### Isolated Classic CAN bench

`can bench-send` is a separate, experimental command for the
[DM-MC02 test firmware](../crates/verlet-embassy/examples/h723-usart/README.md#dm-mc02-classic-can-bench).
Use only an isolated two-node bus without motors. The command fixes the
rate at 1 Mbit/s and the ID at `0x5A2`. It accepts no raw payloads or
repeat count. `can adapters --json` reports `bench_send` when the helper
understands this request and the adapter reports matching timing.
This flag does not establish that the adapter can transmit.

```sh
# Plan offline. Use a fresh run number between 1 and 16777215.
verlet can bench-send "$adapter" --run-id 42 --json
# Send one standard challenge after checking the wiring.
verlet can bench-send "$adapter" --run-id 42 --yes --json
```

The challenge contains `VLT1` followed by the run number as a little-endian
32-bit integer. `--vectors` sends only the 18 length and ID-width cases.
The [bench runner](bench.md) checks the challenge over SWD before it
requests the vectors. Use that runner for hardware tests.

`sdk_completed` means the helper matched every SDK callback and closed the
channel. Confirm delivery separately with the board observer. If the command
reports `can_transmission_incomplete`, some frames may already have gone out.
Read the receiver before starting a new run. Verlet never retries a send.
The desktop, daemon, MCP server and web viewer have no transmit operation.

## Frames recorded by firmware

Firmware that already receives CAN frames can keep counters and the last
frames in RAM. [can-observer.md](can-observer.md) covers the firmware side.
The host finds these observers in the ELF and reads them over SWD, so this
needs no CAN adapter. It shows what one controller accepted and not
everything on the bus. The host never writes to an observer.

The [DM-MC02 bench](bench.md) exposed the observer and its idle counters
over SWD. Reading incoming frames from this observer still has simulated
RAM and linked-image coverage only. The physical test sent frames in the
opposite direction, from the board to the Damiao receiver.

```sh
verlet --chip STM32H723VG --probe <selector> --elf app.elf attach
```

Copy the session ID into `sid`. Listing observers reads no target memory.
The first page starts at the oldest retained event. Pass the decimal
`next` value as `--cursor` to continue. Each client has its own position.

```sh
verlet can --session "$sid"
verlet can --session "$sid" chassis.can --stats
verlet can --session "$sid" chassis.can --limit 32 --json
verlet can --session "$sid" chassis.can --follow --jsonl --output chassis.mcap
# Press Ctrl-C to close the recording.
verlet replay chassis.mcap --instant --jsonl
```

One request returns up to 256 events. `--follow` reads until interrupted.
By default, `--output` saves the requested pages in a new file on this client.
Add `--background` to start a [daemon recording job](recording.md#record-a-can-observer)
instead. The job follows the observer until stopped.
JSON Lines carries a whole page per line. Its `data` array holds the
captured prefix. `length` counts all payload bytes on the bus. An FD frame
with unknown ESI has `"esi": null`. All 64-bit values are decimal strings.

[Desktop](desktop.md#inspect-can-traffic) can open a local probe or join
the session. The [session MCP tool](desktop-ipc.md#connect-an-assistant-to-a-daemon-session)
`session_history` lists sources without arguments. For a page, pass
`{"observer":"chassis.can","limit":32}`. To read counters alone, pass
`{"observer":"chassis.can","mode":"stats"}`.

An image can contain only observers. The web gateway omits their layouts
and refuses frame and counter requests. Counters published as ordinary
signals remain readable.

### Rust readers

```rust
use verlet_core::can::Event;

let index = ElfIndex::from_bytes(&image)?;
let sdk = index.firmware()?.iter().filter_map(|s| s.sdk_signal()).collect();
let layout = ProbeMemory::new("STM32H723VG")?
    .with_can(index.can().clone())
    .sdk_layout("board".parse()?, sdk)?;
let id = runtime.attach_probe(layout, probe, SwdSpeed::Auto, AttachMode::MemAp)?;
let session = runtime.client().open(id)?;

for observer in session.can().expect("a probe session").observers() {
    let stats = session.read_can_stats(&observer.id)?;
    println!("{}: {} frames, {} errors", observer.id, stats.frames, stats.errors);
}

let chassis = "chassis.can".parse()?;
let mut cursor = None;
loop {
    let batch = session.read_can(&chassis, cursor, 256)?;
    for event in &batch.events {
        match event {
            Event::Frame(frame) => println!("{} {:?}", frame.sequence(), frame.data()),
            Event::Lost { first, count, cause } => println!("{first}: {count} {cause}"),
            Event::Restarted => println!("the firmware restarted"),
        }
    }
    cursor = Some(batch.next());
    if !batch.more {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
```

`verlet_daemon::Session` has the same three methods with the same types. Set
`Swd::can` in the `Attach` value to share observers through the daemon.

### Observers and problems

`ElfIndex::can` and `Session::can` list the usable observers and the
problems of the others. They read no target memory. An observer is set aside
in these cases:

- Its record is malformed or has an unknown version.
- Its symbol is missing or does not have the exact size.
- Another observer has the same ID or shares its storage.
- Its storage overlaps an SDK block or an editable signal, or lies outside
  the chip's RAM.

An image with more than 32 observers gets none of them. A problem never
affects a signal or an [STM32 association](stm32.md).

Observers appear under the [session action](session-map.md) `read_history`
with kind `can`. They have independent cursors outside the signal catalog.
Their counters can also be
[ordinary signals](can-observer.md#expose-the-counters-as-signals).

### Counters

`read_can_stats` reads one header and no frame.

| Field | Meaning |
| --- | --- |
| `frames`, `bytes` | Received since the firmware started |
| `errors` | Errors that the firmware's driver returned |
| `fifo_losses` | Reports of a full hardware FIFO. One can stand for many frames |
| `queue_drops` | Frames that a software queue in the firmware lost |
| `overwrites` | Ring slots replaced by later frames. Normal for a full ring, and not a loss |
| `last_us` | Target time of the last frame |
| `restarts` | Firmware restarts seen by this attachment |
| `coherent` | Whether all counters belong to one moment |

The firmware can update the header during every attempt to read it. The
result then has `coherent: false`. Each counter is still a value it really
had, but two counters can differ by a few frames.

### Frames

`read_can` returns a batch of events and the position for the next call.

- All clients of an attachment share the copied frames. Only a reader at the
  end of the shared history makes the probe copy more. The daemon and the
  runtime keep the last 8,192 events of each observer.
- Nothing is copied until a client asks. The first read starts at the oldest
  frame in the ring. Frames replaced before that are not reported as lost.
- One call copies at most 128 words of slots: 25 frames without payload, 18
  with 8 bytes or 6 with 64 bytes. Other reads and watches run in between.
  Call again at once while `more` is set.
- A failed read keeps the cursor valid and loses nothing by itself.

A frame gives its stored bytes in `data()` and its length on the bus in
`len()`. They differ if the observer's payload is shorter. `frame()` returns
a complete `verlet_can::Frame`, and `None` for a partial payload or for a CAN
FD frame whose ESI bit the driver did not report. Missing parts are never
filled in.

These losses are separate, and none is inferred from another.

| Report | Who lost the frames |
| --- | --- |
| `Stats::fifo_losses` | The controller reported FIFO loss. One report can cover multiple frames |
| `Stats::queue_drops` | A software queue dropped frames. An observer before that queue can still capture them |
| `Event::Lost` with `overwritten` | The probe read too slowly. No client of this attachment gets them |
| `Event::Lost` with `invalid` | The slot contradicts the format |
| `Batch::missed` | This reader asked too late for events in the shared history. Another reader can have them |

### Limitations

- The probe must see RAM in store order. Use tightly coupled or non-cacheable
  memory, or leave the data cache off. See
  [observer memory](can-observer.md#memory). The host cannot detect a
  write-back cache and could accept a mix of old and new words.
- Sustained capture needs an SWD link that outruns the bus. If frames arrive
  faster, the host skips to the newer half of the ring and reports what it
  skipped. Choose the capacity for the longest pause between two reads.
- With a [firmware identity](firmware-identity.md), a restart ends the
  session like any other. Without one, the host sees a restart if a count
  went down or the observer was not initialized. It cannot see one if the
  new counts have already passed the old ones. Frames received between the
  last read and a restart are not counted.
- `dlc()` can be derived. A driver that hides the raw DLC reports 8 for a
  classic frame with a DLC of 9 to 15.
- Cursors and history belong to one attachment. Reattaching starts again at
  the oldest frame in the ring.
- An older daemon ignores the observers of an image. `Session::can` then
  returns `None`. It refuses an image that has observers and no signals.

## Terms

| Term | Meaning here |
| --- | --- |
| Bus | One physical CAN network with one nominal bitrate and, for FD, one data bitrate |
| Adapter | A host device with one or more CAN channels, such as a USB adapter |
| Bus owner | The runtime worker that holds one open adapter channel |
| Node | A controller on the bus. A motor driver and a control board are both nodes |
| Bus session | The attachment for the bus itself: frames, statistics and decoded signals |
| Node session | The attachment for one instrumented node reached through a bus owner |
| Description | An optional file that names frames and their fields |

These fit the [existing table](capabilities.md#what-connects-to-what). The
adapter is a device. A CAN channel is an interface. The bus owner is the
session owner for that interface. A decoder and the Verlet over CAN
multiplexer are providers.

## Host adapter

### Recommendation

Start the [hardware bench](bench.md) with the available Damiao USB2FDCAN
and its factory firmware. Its vendor SDK is a separate backend. Verify UART
and CAN coexistence and explicit `read_only` mode before offering it to
clients. The first bench tests use isolated links and fixed patterns.

For the open driver path, use adapters that speak the gs_usb protocol.
A candleLight firmware device on an STM32F072 (CANable 1.0 with candleLight
firmware and similar boards) supports Classic CAN at up to 1 Mbit/s.

| Platform | Backend | Driver install |
| --- | --- | --- |
| Linux | SocketCAN | Use the kernel `gs_usb` driver when available |
| macOS | gs_usb in user space over `nusb` | Verify access to the USB interface on the chosen adapter |
| Windows | gs_usb in user space over `nusb` | Verify that the firmware's WCID descriptors select WinUSB |
| All | In-process virtual bus | None. Used by tests and the demo |

Feed the same `verlet-can` capture ring from each backend. Keep device
discovery and driver dependencies out of the portable frame types.

Reasons, checked against the sources listed under [references](#references):

- The protocol is open and small. The Linux driver source documents it:
  vendor control requests for bit timing, mode and device timestamp, and
  bulk endpoints carrying fixed-layout frames.
- The mode flags include listen-only, hardware timestamps, FD and bus error
  reporting. A device advertises each as a feature bit, so Verlet can report
  an unsupported mode before starting the channel.
- Received frames carry `echo_id` `0xFFFFFFFF`. Transmitted frames come back
  with the host's echo ID. A flag marks an adapter receive overflow.
- The candleLight README states that the firmware works on recent Windows
  versions without a driver. `nusb` supports Windows, macOS and Linux.
- On Linux the kernel driver already claims interface 0 of these adapters.
  SocketCAN also gives access to every other kernel-supported adapter and to
  `vcan` for CI. Detaching the kernel driver to use the user-space backend is
  possible with `nusb` but is not the default.

### CAN FD

Plan FD support from the first version of the gs_usb driver.
The mainline candleLight firmware supports
bxCAN parts only. Its README says STM32G0B1 and STM32G431 boards are not
supported, and the two pull requests that add FD (#139 and #176) are open.

For FD, the candidates are an adapter running CANnectivity, whose README
lists CAN FD, hardware timestamps and automatic WinUSB installation, or a
vendor's own gs_usb firmware. Neither has been tested with Verlet. Choosing
one needs the [bus facts](#decisions-before-hardware-testing) first.

### Alternatives not chosen first

| Option | Why not first |
| --- | --- |
| PEAK PCAN-USB | Needs the vendor library on Windows and a closed third-party library on macOS. Linux works through SocketCAN already |
| SLCAN serial adapters | ASCII over a serial port. No overflow report, no standard FD form, timestamps optional and coarse. A capture could lose frames without saying so |
| Debug probe | SWD reads RAM. It cannot observe frames a node did not store |
| WebUSB in the browser | Start with decoded watches through the [gateway](serve.md). Direct access would need a browser USB backend |

### Is an Embassy gateway helpful?

Not for the first stages. A stock adapter gives passive capture with no
firmware work. An Embassy gateway is useful later in two forms.

- **Adapter firmware.** An Embassy application on a board with FDCAN and USB
  that speaks gs_usb. embassy-stm32 exposes bus monitoring mode on FDCAN and
  silent mode on bxCAN. This fills the FD gap with hardware Verlet controls,
  and the host needs no second driver. It is worth building only if no stock
  FD adapter fits.
- **In-robot bridge.** An instrumented board that is already on the bus
  forwards Verlet messages between its USB or USART link and the bus. One
  cable then reaches every node. It needs changed firmware, so it cannot
  serve passive inspection. It forwards Verlet frames only, never arbitrary
  frames. A future routing envelope would have to carry node addresses.
  Version 1 of the byte stream addresses one device.

## Passive inspection

### Access modes

Attach names one mode. The bus session reports the mode that the adapter
confirmed, not the one requested.

| Mode | Adapter controller | Verlet | Effect on the bus |
| --- | --- | --- | --- |
| `listen_only` | Bus monitoring. It sends recessive bits only | Has no transmit path | None. No ACK, no error flags |
| `read_only` | Normal | Has no transmit path | Acknowledges frames. Sends error flags on frames it judges invalid |
| `active` | Normal | Sends Verlet over CAN frames within a plan | Adds traffic |

**Hardware listen-only** is a property of the controller. For direct USB,
require `GS_CAN_FEATURE_LISTEN_ONLY` and a successful start in that mode.
For SocketCAN, verify the configured bitrate and listen-only mode before
capture. End capture if the interface changes mode. **Software read-only**
means Verlet offers no send operation. A controller in normal mode still
drives the ACK slot and can disrupt traffic if its bitrate is wrong.

The default is `listen_only`. If the adapter cannot do it, attach fails with
`listen_only_unsupported` and names `read_only` as the explicit alternative.
Verlet never falls back by itself.

### Cases Verlet cannot support

- **A lone transmitter expecting an ACK.** A listen-only adapter cannot
  supply it. The transmitter may repeat the frame or report a failed send,
  depending on its retry configuration. Test this on an isolated bench.
- **Unknown bitrate.** Stage 1 requires the bitrate. A later
  `verlet can bitrate` can try listed rates in listen-only mode only.
- **FD traffic on a Classic adapter.** The controller sees FD frames as
  errors. In listen-only mode they are invisible. In `read_only` mode the
  adapter would destroy them, so attach refuses `read_only` when the user
  declares an FD bus and the adapter lacks FD.
- **Individual error frames.** Adapters report controller state, error
  counters and, where supported, bus error events. They do not deliver every
  error frame with its position.
- **Exact transmit time.** The candleLight README states that its echo
  arrives when the frame enters the controller, not when it leaves on the
  bus. This matters for `active` mode only.
- **Electrical faults.** Wrong termination, ringing and ground offsets need
  an oscilloscope. Verlet never changes an adapter's termination switch.
- **Linux interface setup.** Bitrate and listen-only on a SocketCAN
  interface need network administration rights. Stage 1 reads the
  configuration and reports it. The user configures the interface.

### Frames and bus events

`verlet-can` defines the frame. It preserves everything the adapter reports.

```rust
pub enum CanId { Standard(u16), Extended(u32) }

pub struct Frame {
    pub id: CanId,
    pub kind: FrameKind,     // Classic { remote } or Fd { brs, esi }
    pub dlc: Option<u8>,     // original code if known, independent of data length
    pub data: Data,          // 0..=8 bytes Classic, 0..=64 bytes FD
}

pub struct BusEvent {
    pub sequence: u64,       // assigned by the bus owner, never reused
    pub host_us: u64,        // monotonic host time at receipt
    pub adapter_us: Option<u64>, // unwrapped adapter timestamp
    pub body: Body,
}

pub enum Body {
    Rx(Frame),
    TxEcho(Frame),                       // active mode only
    Dropped { stage: Stage, count: Option<u64> },
    State(ControllerState),              // active, warning, passive, bus-off, counters
    BusError(BusErrorKind),              // when the adapter reports them
}
```

- **Identifiers.** Standard and extended IDs are different values. `0x123`
  standard never equals `0x123` extended in a filter, a description or a
  recording.
- **Data.** Preserve a reported Classic DLC of 9 to 15 alongside its 8 data
  bytes. [SocketCAN](https://docs.kernel.org/networking/can.html) can omit
  the original code for 8-byte frames. If the backend cannot distinguish
  8 from 9 to 15, record `null`. A remote frame has a requested length
  and no payload. FD keeps BRS and ESI.
- **Timestamps.** Every event has host time. An adapter with
  `GS_CAN_FEATURE_HW_TIMESTAMP` adds a 32-bit microsecond counter. It wraps
  every 2^32 µs, about 71.6 minutes. The bus owner unwraps it from frame
  order and a periodic `GS_USB_BREQ_TIMESTAMP` read. SocketCAN supplies the
  kernel receive time, or the hardware time where the driver has one.
- **Clock.** Add a third clock name, `adapter`, beside `host` and `target`.
  The session reports which one a stream uses. Verlet does not convert
  between them, as [today](architecture.md#bindings-and-time).
- **Drops.** Report the adapter overflow flag separately from kernel and
  reader loss. On Linux, difference consecutive
  [`SO_RXQ_OVFL` counters](https://man7.org/linux/man-pages/man7/socket.7.html)
  modulo 2^32 when available. A cursor that falls behind the ring gets
  its own skipped sequence range. Never charge that loss to other readers
  or count it again as a bus drop. An unknown count is `null`.

### One capture, many readers

The bus owner reads every frame into one bounded ring. Readers hold cursors
into it, like [watches](subscriptions.md). A slow reader loses its own
frames and sees a `Dropped` event with the count. It never slows the owner
or another reader.

```text
adapter ─ backend ─ bus owner ─┬─ frame ring ─┬─ can dump (CLI)
                               │              ├─ recorder (MCAP)
                               │              └─ desktop, web, MCP
                               ├─ decoder ── bus session catalog ── watches
                               └─ Verlet mux ─┬─ node session 0x11
                                (active only) └─ node session 0x12
```

Raw frames need their own stream. Even at 135 bits per frame, a 1 Mbit/s
Classic bus carries about 7,400 standard 8-byte frames per second. Shorter
frames can arrive faster. This exceeds the 1000 Hz watch ceiling,
and the [value types](types.md) have no byte string. Expose raw capture
as a bus session operation with a bounded batch response. The existing
`trace` and `event` roles are display hints and grant no operations.
Avoid a synthetic numeric watch for raw bytes. Decoded signals use ordinary
watches with a CAN source binding.

### Filtering

| Level | Where | Effect on a recording |
| --- | --- | --- |
| Reader | Bus owner, per cursor | None. Other readers still see everything |
| Source | Kernel (`CAN_RAW_FILTER`) or adapter | Frames never reach Verlet |

A reader filter is a list of `id/mask` pairs with the ID width, plus
optional direction and frame kind. A source filter is an attach option. It
is saved in the session and in every recording header, because nobody can
tell a filtered frame from an absent one afterward. The gs_usb protocol has
no filter request, so a source filter exists on SocketCAN only.

### Typed signals from frames

A decoder is a provider. It turns matching frames into records and
publishes them through a `stream` binding. Each frame is one observation
with the frame's timestamp. Clients then use the existing tree, field
selection, plots, model view and recorder without CAN knowledge.

The description is an optional file. Without one, the bus session still
offers frames and statistics. The file belongs to the user's project, not to
Verlet. `verlet-core` contains no motor, vendor or robot names.

```toml
# chassis.can.toml. IDs, names and scales here are placeholders.
[[message]]
capability = "bus.motor_a.feedback"
id = 0x123
extended = false
length = 8
period_ms = 1
fields = [
  { name = "angle",       byte = 0, type = "u16", endian = "big", scale = 0.000767, unit = "rad" },
  { name = "speed",       byte = 2, type = "i16", endian = "big", unit = "rpm" },
  { name = "current",     byte = 4, type = "i16", endian = "big", scale = 0.001, unit = "A" },
  { name = "temperature", byte = 6, type = "u8",  unit = "°C" },
]
```

This yields one capability with a four-field record, like
[`motor.state`](capabilities.md#selecting-fields-of-a-structured-value).

- A field has a byte offset, an integer type, an endianness, and optionally
  a bit offset and width for packed fields. A multiplexed message names a
  selector field and one field list per selector value.
- A field without `scale` keeps its integer type. A scaled field becomes
  `f32`, the only float Verlet has. A 32-bit raw count can lose precision
  that way, so the description can expose the raw integer as a second field.
- A frame with the wrong length produces a gap with reason `length_mismatch`
  and is counted. It never decodes partially.
- `period_ms` lets the session report a stale signal. It does not create
  samples.
- The watch rate is a ceiling for a decoded stream. Below the frame rate,
  the decoder keeps the newest frame per slot and reports the binding as
  decimated. This does not change raw capture. Report any actual loss on
  the raw stream separately.
- Start with the small TOML form. A DBC importer can target the same
  decoder if the first projects already have databases.

Motor feedback is the first test of this path. The real frame layouts must
come from the motor vendor's documents and a capture of the actual bus.
None are recorded in this repository, so this proposal fixes none.

### Recording and replay

Add one channel per bus to the MCAP file, `/verlet/can/<bus>`, with a new
`verlet.v1.CanBatch` message in the recording schema.

- The declaration holds the adapter kind, bitrate, FD data bitrate, the
  confirmed access mode, the clock, source filters and the SHA-256 of each
  description in use. Include the bounded decoding definitions so replay
  can reproduce the original interpretation without the project directory.
- A batch holds consecutive bus events with their sequence numbers, both
  timestamps, ID width, flags, DLC and data bytes. Drops and state changes
  are events in the same order as frames.
- Decoded signals can be recorded as ordinary stream channels in the same
  file. They are a convenience. The frames are the record.
- `replay` rebuilds decoded signals from the frames. It accepts a different
  description than the one used at capture, so a capture made before the
  description existed becomes readable later.
- Replay never transmits. Sending a capture back onto a bus is not part of
  this proposal.
- As with the [events channel](recording.md#file-contract), older builds
  reject a file that contains the new channel.

Keep the [recording limits](recording.md#limits-and-failure-handling).
At 7,400 frames/s and an illustrative 24 encoded bytes per event, 128 MiB
lasts about 12 minutes. The current two-million-event limit would be
reached in about 4.5 minutes if each frame counted individually. For the
first slice, count each decoded event. Batching must never bypass replay
memory limits. Longer captures need a separate bounded, disk-backed reader.

### Access through the daemon

The bus owner lives in the runtime, so the [daemon](daemon.md) hosts it
without a new ownership model. `Attach` gains a CAN variant.

```proto
message Can {
  string adapter = 1;                 // "gs_usb:<serial>", "socketcan:can0", "virtual:<name>"
  uint32 bitrate = 2;
  optional uint32 data_bitrate = 3;   // present for FD
  string mode = 4;                    // "listen_only", "read_only", "active"
  repeated CanDescription descriptions = 5; // bounded, parsed by the attaching client
}
```

The daemon validates the description again and enforces limits on total
bytes, messages, fields and field ranges. Only the attaching client opens
project files. Browser and MCP clients cannot request a file by path.

```sh
verlet can adapters
session=$(verlet attach --can gs_usb:0041002A --bitrate 1000000 --describe chassis.can.toml)
verlet can stats --session "$session"
verlet can dump --session "$session" --id 0x120/0x7F0 --count 3 --jsonl
verlet watch bus.motor_a.feedback --select speed --session "$session" --rate 500 --count 10
verlet record --frames bus.motor_a.feedback --session "$session" -o bus.mcap --json
# Use the job ID from the previous command.
verlet recordings --session "$session" --stop "$job"
verlet detach "$session"
verlet replay bus.mcap --describe chassis.can.toml --jsonl
```

```jsonl
{"sequence":"1042","host_us":"18234610","adapter_us":"18234567","dir":"rx","id":"0x123","ext":false,"kind":"classic","dlc":8,"data":"1f400120fff62a00"}
{"sequence":"1043","host_us":"18235101","dropped":{"stage":"adapter","count":null}}
```

| Client | Passive access |
| --- | --- |
| CLI | `can adapters`, `can dump`, `can stats`, plus `watch`, `record` and `replay` as today |
| Desktop | A bus tab: a table of IDs with count, period and last data, and the decoded signals in the existing browser and charts |
| Web | Decoded watches work first. Add a bus table only once the gateway explicitly permits bounded frame reads for the served session |
| MCP | `session_can_stats` and `session_can_frames` with a filter and a bounded count, beside the existing read-only session tools |

```rust
let id = runtime.attach_can(CanAttach::listen_only("gs_usb:0041002A", 1_000_000))?;
let bus = runtime.client().open_bus(id)?;
let mut frames = bus.frames(Filter::id_mask(CanId::Standard(0x120), 0x7F0))?;
loop {
    match frames.recv_timeout(Duration::from_millis(250))? {
        FrameReceive::Event(event) => inspect(event),
        FrameReceive::TimedOut => continue,
        FrameReceive::Closed => break,
    }
}
```

## Verlet over CAN

### Layers

```text
logical messages   hello, catalog chunk, read, subscribe, sample, write, reply   (firmware-runtime.md)
CAN framing        identifier layout, fragmentation, budgets, discovery          (this document)
byte-stream frame  delimiting and checksum for USART, USB and RTT                (firmware-runtime.md)
```

Reuse the `no_std` [logical codec](firmware-runtime.md#logical-messages)
in `verlet-firmware`. CAN adds addressing and fragmentation in the
`no_std` part of `verlet-can`. Gate host drivers separately. USART, USB
and RTT use byte-stream framing instead. Neither CAN path uses COBS.

### Identifiers and arbitration

Use 29-bit extended identifiers by default.

| Bits | Field | Notes |
| --- | --- | --- |
| 28..18 | Base | Set per bus in the plan. The same value in every node build |
| 17..16 | Class | 0 host request, 1 node reply, 2 node sample, 3 discovery |
| 15..9 | Node address | 1 to 126. 127 addresses every node |
| 8..0 | Slot | Low 9 bits of tag or stream ID, or a discovery discriminator |

- The slot only routes fragments. Validate the lease and full 32-bit
  request tag or 16-bit stream ID in the reassembled message.
- Reserve a range that the existing network permits. A different ID width
  distinguishes frames but does not guarantee that every controller accepts
  extended traffic or that application filters ignore it.
- A node's address is in every identifier it sends. Two correct nodes never
  send the same identifier.
- A lower identifier wins arbitration. A standard data frame also wins
  against an extended frame with the same first 11 bits. For lower priority
  than existing traffic, choose a base strictly above every standard ID and
  every extended ID's top 11 bits. If none is available, the plan fails.
- Among Verlet frames, requests beat replies and replies beat samples. A
  node still finishes the current message first. Drain old samples before
  a subscription change reply, even though replies win arbitration.
- Losing arbitration does not make Verlet free. A frame that has started
  cannot be interrupted. Each Verlet frame can delay a control frame by one
  frame time: up to 160 µs for an extended 8-byte Classic frame at 1 Mbit/s.
- In the node, Verlet uses one transmit slot at a time. This keeps frames
  with equal identifiers in order and keeps the node's own control frames
  from waiting behind a queue of Verlet frames.

A plan file holds the base, the budget and the known nodes. No default base
is proposed. Check the network's assigned IDs, including boot, fault and
maintenance traffic. A passive capture can disprove a proposed allocation.
Silence during a capture cannot prove that an ID is free.

### Fragmentation

Byte 0 of every Verlet frame is a header.

| Header bit | Meaning |
| --- | --- |
| 7 | First frame of a message |
| 6 | Last frame of a message |
| 5..0 | Frame counter within the message, starting at 0, modulo 64 |

| Form | Layout after the header | Message bytes |
| --- | --- | --- |
| Single, up to 8 bytes | Message | Up to 7 |
| Single, FD above 8 bytes | 1-byte length, message, padding | Up to 62 |
| First of several | 2-byte length, message start | 5 Classic, 61 FD |
| Middle | Message bytes | 7 Classic, 63 FD |
| Last | Message end, CRC-16, padding | Remaining bytes |

- For multi-frame messages use CRC-16/IBM-3740 over the complete logical
  message. Encode length and CRC little-endian. Exclude headers and padding.
  Keep both CRC bytes in the last frame. Allow a CRC-only last fragment,
  shortening the previous fragment by a byte when needed on Classic.
  Pad FD frames with zeros to the next legal length. The declared message
  length locates the CRC in the last frame. Fill nonfinal FD frames.
- Allow one in-flight message per identifier. A new first frame replaces
  any incomplete message and reports a loss. Reject bad counters, invalid
  lengths, CRC failures and expired messages. Bound reassembly bytes across
  all identifiers, including incomplete discovery replies. Never dispatch a
  partial request.
- Limit each logical message to 250 bytes including its kind, or the
  lower negotiated limit. Even a maximum message needs only 37 Classic
  frames. Its counter never wraps.
- The proposal omits per-transfer flow control for broadcast samples.
  Require fixed receiver limits, paced transmission and loss reporting.
  Compare this with ISO-TP for directed transfers before fixing the format.
- The header idea follows the DroneCAN tail byte (start, end, toggle and
  transfer ID). The layout differs, and Verlet is not compatible with
  DroneCAN or Cyphal.

### Bandwidth budget

Frame times at 1 Mbit/s Classic, with worst-case bit stuffing and the 3-bit
gap between frames. The counts are computed from the frame layout.

| Frame | Bits | Time | Frames per second on an otherwise idle bus |
| --- | --- | --- | --- |
| Standard, 8 bytes | 135 | 135 µs | 7,407 |
| Extended, 8 bytes | 160 | 160 µs | 6,250 |

Five standard 8-byte frames at 1 kHz consume 675 kbit/s. For illustration,
allow Verlet 10% of the whole bus, or 625 extended frames per second.
Budget conservatively as if every frame used all eight bytes. For N
logical bytes above seven, count `ceil((N + 4) / 7)` Classic frames,
including length and CRC. A [sample](firmware-runtime.md#throughput)
costs 19 bytes plus its values.

| Values per sample | Logical bytes | Classic frames | Bus share at 100 Hz |
| --- | ---: | ---: | ---: |
| 1 × f32 | 23 | 4 | 6.4% |
| 2 × f32 | 27 | 5 | 8.0% |
| 8 × f32 | 51 | 8 | 12.8% |
| 32 × f32 | 147 | 22 | 35.2% |

One scalar splits into 5 + 7 + 7 + 4 bytes plus the CRC. At 1 kHz that
would take 64% of the bus. Two separate scalars at 100 Hz need 12.8%.
Grouping them on the same node at the same rate brings that down to 8%.
Refuse any change over budget with status 8 and leave existing sets intact.

- A `PING` with one active set costs two frames for the 9-byte request
  and five for the 27-byte reply, once per second per node. A 66-byte
  `HELLO` reply takes ten frames.
- For the [97-entry example](firmware-runtime.md#typed-discovery-and-handles),
  14 requests of 11 bytes, 13 replies of 223 bytes and one of 193 bytes
  take 500 frames. Allow 0.8 s at the full illustrative budget before
  contention or other traffic. Cache only on matching build and catalog hash.
- With FD, a 23-byte sample needs 25 bytes with framing, padded to 32.
  Eight values fit a single 64-byte frame. Budget the configured nominal
  and data bitrates separately. Cap the frame length in the plan to bound
  interference with control traffic.

The plan sets **one budget per bus**. Reserve capacity for requests,
replies, discovery, renewals and diagnostics first. Divide the remaining
capacity among nodes. The host admits subscriptions against both the node
share and the bus total. Each node enforces the smaller of its build limit
and its assigned share. Pace frames with a bounded burst allowance, since
a one-second quota alone permits a whole second's traffic in one burst.
Use worst-case frame time for the configured format and bitrates. Account
for retries or disable automatic retransmission for instrumentation. If the
controller cannot bound retries without changing control traffic, keep the
bus passive. Report requested and observed rates separately.

### Coexistence and collisions

- **Silent by default.** A node sends no Verlet frame until it receives a
  valid host frame. An instrumented robot with no host attached has the same
  bus traffic as an uninstrumented one.
- **Lease.** Send a directed `PING` every second per node. After three
  seconds without renewal, stop streams, purge queues and invalidate
  handles. A broadcast cannot renew a lease.
- **Check before transmit.** `active` attach listens first. It refuses if it
  sees a frame in the plan's range that is not valid Verlet framing, or a
  host request it did not send. One active host per bus is supported. A
  second host can attach in `listen_only` mode.
- **Plan check from a capture.** `verlet can plan --check bus.mcap` reports
  every identifier in a passive capture that falls inside or above the
  proposed base.
- **Duplicate node address.** Two nodes with one address would send equal
  identifiers with different data. The controllers see bit errors and
  may retransmit. A 9-bit discriminator derived from the node identity
  reduces collisions but cannot guarantee uniqueness. Require addresses to
  be provisioned uniquely. Verify the expected node identity during directed
  setup before enabling writes. On conflicting replies, report
  `address_conflict` and stop addressing that node. Discovery alone cannot
  certify that an address has only one owner.
- **Transmit failure.** A node that cannot send a Verlet frame within 50 ms
  aborts it. After repeated failures it disables Verlet until the next host
  discovery. It never retries without bound.
- **Bus-off on the host.** The bus owner stops transmitting, reports the
  state and ends node sessions. It does not restart the controller in a loop.
- **Interrupt load.** Every extra frame costs time on nodes that accept all
  identifiers. Nodes should filter the Verlet range out in hardware unless
  they are instrumented.

### Discovery, identity and reconnect

Discovery is opt-in. `active` attach with a plan that lists nodes sends only
to those addresses. `verlet can discover` sends one broadcast frame. Each
node answers after a random delay of up to 50 ms.

1. A one-frame discovery reply carries the version, address and a hash of
   the node ID. This is a hint. A directed CAN discovery query returns the
   full provisioned node ID for comparison against the plan. A firmware
   build ID alone cannot distinguish two boards running the same image.
2. Send `HELLO` to the node with a fresh lease. Its reply carries build
   and boot IDs, catalog entry count and hash, and the node's limits.
3. The host applies the existing [identity rules](capabilities.md#where-declarations-come-from).
   A matching ELF adds its declarations. A mismatched one is ignored.
4. The host opens a node session with its own session ID and catalog.

Numeric handles and streams belong to one boot and one lease.
Bind replies and samples to the negotiated session. When the boot or lease
changes or the node stops answering, the host ends that node session's
watches with a terminal error, as on a
[probe](firmware-identity.md#what-the-user-sees). Other node sessions and
the bus session continue. Rediscovery creates a new node session. Watches
do not move to it by themselves.

### Checked writes

A write maps to the firmware [`exchange`](firmware-sdk.md#what-a-request-can-come-back-as):
a request ID, a handle, a complete value and the expected revision. Over CAN
the request must bind to the expected boot and lease. The firmware checks
both again in the control tick. The reply carries the outcome, boot ID,
active value, revision and tick.

- Only enable writes on `active` attach with a verified node ID, nonzero
  boot ID and explicitly exposed write operation.
- The [write request](firmware-runtime.md#checked-writes-stage-2) occupies
  27 logical bytes including the lease, full boot ID and tag. It needs
  five Classic frames. Reserve another five for the 31-byte outcome reply.
- If the reply is lost, the outcome is unknown. The host reads the
  parameter's state back and reports what it finds. It never resends by
  itself. A manual resend expects the old revision and comes back `Stale` if
  the first one applied.
- Every write enters the session's [write journal](daemon.md#writes-parameters-and-the-journal)
  and the recording's events channel, as SWD writes do.
- There is no raw frame transmit command. A client cannot send motor
  commands through Verlet.

### One bus owner, several nodes

The bus owner is the only code that touches the adapter. The Verlet
multiplexer is a provider on it.

- **Receive.** The multiplexer sees every frame, selects the plan's range
  and routes by node address to a per-node reassembler. Completed messages go
  to that node's session state. All frames still enter the frame ring, so a
  recording holds the Verlet traffic and the control traffic on one timeline.
- **Transmit.** One queue with round-robin between nodes and the host
  budget. Each node has one request in flight, matched by lease and full tag
  after reassembly.
- **Sessions.** Each node session has its own catalog, build and boot
  identity, write permission and lifetime. Detaching the bus closes them all.
  This changes one rule of the [runtime](runtime.md): a worker would serve
  several session IDs instead of one.
- **Time.** A sample has the node's source time from the logical message
  and the adapter time of its last frame. Both are kept. Verlet does not
  merge them.

```sh
bus=$(verlet attach --can gs_usb:0041002A --bitrate 1000000 --active --plan bench.can-plan.toml)
verlet can nodes --session "$bus"
# Use the session ID listed for the desired node.
verlet watch motor.state --select speed --session "$node" --rate 100 --count 10
verlet write motor.kp 1.8 --expect 0.5 --session "$node"
```

## Tradeoffs

| Choice | Gain | Cost |
| --- | --- | --- |
| gs_usb plus SocketCAN | Open protocol, `vcan` in CI | Two backends. FD hardware is unsettled |
| Listen-only by default | No ACK or active error flags from the adapter | Cannot supply an ACK to a lone transmitter |
| Dedicated frame stream | Full bus rate, exact bytes | A second stream type beside typed watches |
| Own description format | Small, testable, no proprietary dependency | Users with DBC files wait for the importer |
| Extended identifiers | Room for addressing and priority classes | Requires a reserved range and extended-frame support |
| No flow control | Works with observers, fewer frames | Receiver overflow shows up as a counted loss, not as backpressure |
| Node sessions | Identity and write permission stay per node | The runtime's one-session-per-worker rule changes |

## Staged plan

| Stage | Status | Scope | Tests |
| --- | --- | --- | --- |
| 1 | [Implemented](#stage-1-status) | `verlet-can`: frame types, virtual bus, description parser, decoder, `CanBatch` recording and replay | Hardware-free. Decode vectors for both byte orders, signed and packed fields. DLC table. Timestamp unwrap across 2^32. Drop accounting at each stage. Replay equals capture byte for byte |
| 2 | Direct Damiao capture implemented | Remaining work includes gs_usb and SocketCAN backends, `attach_can`, daemon `Attach`, CLI `can` commands | Scripted SDK callbacks, the [DM-MC02 bench](bench.md), then a simulated gs_usb device and Linux `vcan` |
| 3 | Proposed | Passive capture on a bench bus | Hardware. Compare against `candump` on the same bus. Prove listen-only: a lone transmitter must report missing ACKs. Open the adapter on macOS and Windows. Count drops at full bus load for 10 minutes |
| 4 | Proposed | Desktop bus tab, web table, MCP frame tools | Hardware-free on the virtual bus and on replay |
| 5 | Proposed | Verlet over CAN codec and host multiplexer | Hardware-free. Simulated nodes on the virtual bus: frame loss, reordering, duplicate address, reset during a write, lost reply, budget refusal, lease expiry, two nodes with separate identities |
| 6 | Proposed | Embassy node example on a board with FDCAN or bxCAN | Hardware. Flash, RAM and control tick against the [firmware targets](firmware.md#fleet-h7-acceptance-targets). Delay added to existing frames, measured from adapter timestamps with Verlet off and on |
| 7 | Proposed | Optional: Embassy gs_usb adapter firmware, in-robot bridge | Hardware |

Stages 1 to 4 deliver passive inspection and do not depend on the firmware
runtime proposal. Stage 5 starts when its logical messages are agreed.

### Stage 1 status

Stage 1 is implemented and tested without hardware. Where the code and a
sketch above differ, this section describes the code. Try the
[capture and replay example](recording.md#passive-can-capture) to see the
decoder read motor speeds from a saved virtual bus.

```sh
cargo test -p verlet-can -p verlet-recording
```

**Frames and events.** `Frame` checks its parts at construction and exposes
them through accessors, so every `Frame` is one a bus can carry. `CanId`
keeps the width in the value. `BusEvent` and `Body` match the sketch. The
loss stages are `adapter`, `kernel`, `backend` and `reader`.

**Capture ring.** `Ring` is the bus owner's side. `Ring::ingest` takes one
adapter `Report`, assigns the sequence, unwraps a 32-bit adapter counter and
updates the bus totals. `Ring::frames(filter)` returns a `Frames` cursor with
`try_recv` and `recv_timeout`. A new cursor starts at the next event.

- A full ring discards its oldest event. A cursor that fell behind receives
  one `reader` loss event. Its sequence is the first skipped sequence and its
  count is the number of ring events skipped, before filtering.
- `Ring::stats` counts frames, echoes, bus errors and the `adapter`,
  `kernel` and `backend` loss reports, with the lost frames where the stage counts them.
  It never contains a reader's own loss.
- A filter holds up to 64 `id/mask` patterns with the ID width, a direction
  and a frame format. Loss, state and bus error events always pass.
- Host time never decreases in sequence order. The ring raises an earlier
  stamp to the previous one.
- The unwrapper places each reading within 2^31 µs of the latest one. A bus
  that is quiet for longer needs `Ring::sync_adapter_time` from a periodic
  counter read. No backend calls it yet.

**Virtual bus.** `VirtualBus` has a simulated clock. Test code transmits
frames and reports controller states and bus errors. Each `VirtualAdapter` is
listen-only and has a bounded queue. It reports a full queue either as an
adapter overflow flag without a count or as a kernel counter with one. Its
optional 32-bit counter starts at a chosen value, so a test can cross the
wrap. The code that moves reports from an adapter into a ring is one loop in
the caller. There is no backend trait and no `virtual:<name>` lookup yet.

**Descriptions.** `Description::parse` reads the TOML form above and keeps the
file text with its SHA-256. `Decoder::new` combines up to 8 descriptions and
`Decoder::decode` returns a record, a length mismatch or nothing.

- Field types are `u8`, `u16`, `u32`, `u64`, `i8`, `i16` and `i32`. These are
  the integers Verlet [values](types.md) have. A type wider than one byte
  requires `endian`.
- A packed field adds `bit` and `bits`. The decoder loads the whole integer
  at `byte` in its byte order, then takes `bits` bits starting at bit `bit`
  of that integer, where bit 0 is the least significant. A signed field
  extends the sign from its top bit. `bit` defaults to 0 and `bits` to the
  rest of the type.
- A multiplexed message has `selector = { byte, type, ... }` instead of
  `capability` and `fields`, and one `[[message.case]]` table per selector
  value with `value`, `capability` and `fields`. Each case is its own
  capability. A selector value without a case is counted and produces
  nothing. A wrong length on a multiplexed message applies to all its cases.
- Limits: 256 KiB per file, 1024 messages, 256 cases per message, 64 fields
  per signal, 128 bytes per name and 32 bytes per unit. Unknown keys,
  repeated identifiers, capabilities, cases or field names and a field
  outside the message length are errors.

**Recording.** `BusCapture::write` records one `Frames` cursor to a new file.
`Recording::open_buses` reads it back and `Recording::buses` returns each
bus with its declaration, descriptions and events. To rebuild signals, feed
the events to a `Decoder` made from the stored or any other description.

- The schema is `verlet.v1.CanBatch` in
  [recording.proto](../crates/verlet-wire/recording.proto). A channel holds
  one declaration, then batches of events, then one finish. The declaration
  stores each description file in full with its hash.
- Every event counts against the [recording limits](recording.md#limits-and-failure-handling)
  of 2 million events and 128 MiB, shared with the watch streams of the
  same file. A batch holds at most 1024 events and 256 KiB, and the reader
  checks the size before decoding it. A file holds at most 16 buses. A
  capture that reaches a limit ends with the `recording_limit` diagnostic
  and stays playable.
- The reader requires increasing sequences and non-decreasing host time,
  and checks every frame, name and description again. Sequences may skip,
  because a recorder can use a filter.
- `Recording::open` still requires a watch stream. It reads the buses of a
  mixed file and rejects a file with buses only as `no Verlet streams`. Use
  `verlet can replay` for a bus-only recording.

Not in stage 1:

- Access modes other than the virtual adapter's `listen_only`, source
  filters, bitrate handling and every physical backend.
- The bus session, the `adapter` clock name in the runtime, decoded watches,
  decimation and stale reporting from `period_ms`. `verlet-core` uses only
  the frame types of `verlet-can`.
- One file with watch streams and a bus written by one recorder. The reader
  accepts such a file. `BusCapture` writes one bus and no watch streams.
- A per-identifier table of counts and periods, a scale offset, a `bool`
  field type and the DBC importer.
- A `no_std` build of the frame types for stage 5.

## Decisions before hardware testing

The virtual bus and MCAP work can start without hardware choices. Keep
decoded watches at the current 1 kHz limit, leave Linux network configuration
to the operator and exclude arbitrary transmit. Defer the Embassy bridge.

Before stage 3, identify the available adapters, Classic or FD operation,
bitrates and a known frame layout to test. A capture can confirm the
layout. It cannot establish every node's compatibility with extended IDs.

Before stage 5 goes on a real bus, agree on assigned addresses, reserved
identifiers, the permitted traffic budget and the longest acceptable delay
to existing messages. The 10 % example is illustrative. With no plan the
allowed instrumentation transmit budget is zero.

## Shared runtime contract

Run the same [message vectors](firmware-runtime.md#byte-stream-framing)
through both transports, comparing logical bytes after reassembly. Test
[subscription cutovers](firmware-runtime.md#subscriptions) while older
samples are fragmented, [lease expiry](firmware-runtime.md#overload-leases-and-reconnect)
during a stalled transmit and [checked writes](firmware-runtime.md#checked-writes-stage-2)
across resets. CAN capture keeps its own adapter timeline. Only the node's
[target time and sequence](firmware-runtime.md#time-sequence-and-gaps)
drive a runtime watch.

## References

Checked on 2026-12-22.

- [Linux `gs_usb.c`](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/tree/drivers/net/can/usb/gs_usb.c):
  control requests, mode and feature bits, frame flags, `echo_id`, the
  32-bit `timestamp_us` and the device ID table.
- [candleLight firmware README](https://github.com/candle-usb/candleLight_fw):
  supported boards, the FD limitation, echo timing and WCID descriptors.
  Pull requests 139 and 176 were open.
- [CANnectivity README](https://github.com/CANnectivity/cannectivity): CAN
  FD, hardware timestamps and WinUSB.
- [nusb](https://docs.rs/nusb/0.2.9/nusb/): platform support and
  `detach_kernel_driver`.
- [embassy-stm32 CAN](https://github.com/embassy-rs/embassy/tree/main/embassy-stm32/src/can):
  `OperatingMode::BusMonitoringMode` for FDCAN and `set_silent` for bxCAN.
- [Linux SocketCAN documentation](https://docs.kernel.org/networking/can.html):
  `CAN_RAW_FILTER`, `CAN_RAW_ERR_FILTER`, `len8_dlc`, listen-only mode and `vcan`.
- [DroneCAN transport layer](https://dronecan.github.io/Specification/4.1_CAN_bus_transport_layer/):
  transfer ID, toggle bit and transfer CRC.

Not checked against a primary source: the ISO 11898-1 text behind the bit
counts, the FD frame time and `nusb` access to a vendor interface on macOS
without extra entitlements. Verify adapter behavior and loss reporting on
the bench before relying on them.
