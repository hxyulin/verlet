# Hardware bench plan

The [DM-MC02 Classic CAN bench](../crates/verlet-embassy/examples/h723-usart/README.md#dm-mc02-classic-can-bench)
tests the board transmitter, [Damiao receiver](can.md#damiao-usb2fdcan)
and MCAP replay. The [reverse check](can.md#isolated-classic-can-bench)
is experimental. External CAN FD and a combined external CAN and UART
test remain planned.
Start with the DM-MC02, its SWD probe and the Damiao adapter on CAN1.
The other board and UART cable add independent tests. Keep the CAN cable in place throughout the routine suite.

## Start with SWD alone

Use the [DM-MC02 desktop test](../crates/verlet-embassy/examples/h723-usart/DEMO.md)
to exercise build, flash, reconnect, tuning, recording, RTT and CAN loopback
with one probe. The motor is simulated. The controller loops back frames
internally. Use the separate images below to check external traffic.

## Wire once

| USB device | Leave connected to | What it checks |
| --- | --- | --- |
| CMSIS-DAP probe | DM-MC02 SWD | Controller state, actual RX frames and firmware counters |
| Damiao USB2FDCAN, CAN port | DM-MC02 CAN1, FDCAN1 on PD0/PD1 | Classic CAN and CAN FD in both directions |
| Optional UART on the same adapter | DM-MC02 three-pin USART1, PA9/PA10 | Raw serial, Verlet serial, task tracing |
| Optional OmniCtrl 2 Pro J-Link OB | Its own MCU, with no external bus cables | Second session, SWD, tuning and recording during DM tests |

Before powering up, confirm the connector labels against the actual board
revision. Check ground and crossed TX/RX, compatible logic levels, CAN H to H
and L to L, a common reference and termination at both ends. The adapter has
a switchable 120 Ω terminator. Use the two-pin CAN connector and the
signal-only serial cable. Keep motors and other nodes disconnected.
See the [DM-MC02 manual, pp. 4–7](https://github.com/dmBots/DM-MC02/blob/master/manual/达妙科技DM-MC-Board02电机开发板使用说明书V1.1.pdf)
and [adapter manual](https://github.com/dmBots/dm-tools/blob/master/USB2CANFD/达妙科技-USB转CANFD模块使用说明书V1.0.pdf).

Bind each probe by its full selector and each USB interface by serial or
physical path. Both MCUs can identify as H723. Reject missing, ambiguous or
swapped roles before any reset or write. Record the USB descriptors, actual
DAP transport, adapter firmware and SDK versions. Detect the UART and CAN
interfaces separately. Test both open orders before claiming concurrent
support. If the driver claims the whole device, close one interface before
opening the next. Report the combined test as skipped and keep the wiring.

### Remote baseline

Use [SSH](guide.md#use-a-remote-probe-over-ssh) to attach the DM-MC02 on
the bench host. Check `diagnostics --session` for the negotiated backend.
The Horco probe on the first bench reported CMSIS-DAP v1 over HID at
4 MHz SWD. The Damiao adapter (`34b7:6877`) exposed three vendor interfaces
and a CDC serial function. Enumeration alone cannot establish CAN channel
mapping, adapter firmware version or simultaneous CAN and UART operation.

Before changing firmware, share one read-only heartbeat watch at 50 Hz.
Collect 250 CLI samples while MCP requests 100 and the live viewer plots
the signal through an [SSH tunnel](serve.md#external-access). Compare
timestamps and values at the source, independent of network arrival time.
Record another 100 samples on the bench host, then replay them and check
for gaps. Detach and confirm the session disappears.

Skip UART and task tracing when the serial cable is absent. With one board,
skip the OmniCtrl gain and cross-board checks. Report each skipped check
separately from the DM-MC02 results.

## First extension

Keep the adapter on its factory firmware. Damiao documents [transparent
UART](https://github.com/dmBots/dm-tools/blob/master/USB2CANFD/达妙科技-USB转CANFD模块使用说明书V1.0.pdf)
and a [closed CAN transport](https://github.com/dmBots/dm-tools/blob/master/USB2CANFD/SETUP.md).
Use the existing serial backend for UART. Start CAN with the
[DM Device SDK](https://github.com/dmBots/dm-device-sdk/blob/master/C%26C%2B%2B/lib/v1.1.0/dmcan.h).
Check [firmware compatibility](https://github.com/dmBots/dm-tools/blob/master/USB2CANFD/SDK/UPDATE.md)
before enabling a channel. Never change adapter firmware as part of a test.

The [helper](../tools/damiao/README.md) verified device selection, firmware
and timing on Metis with firmware `app v1.0.0.5`. The adapter reported Classic
CAN at 1 Mbit/s. With the DM-MC02 on CAN1, the one-frame challenge and
19-frame sweep matched the controller count and MCAP replay. The adapter
classified all 20 frames as RX, including both ID widths and lengths 0–8.
It reported no echoes, errors or drops. FD, TX echoes and overload still
have only software coverage.

A failed first challenge on this bench produced zero completed sends and
zero received frames. The controller cancelled the request and the board
returned to idle. Check board power and wiring before retrying. The runner
reads FDCAN1.PSR after a failed send, which clears its last error code.

For the reverse direction, `bench.py --reverse --sweep` drains old history,
sends one numbered adapter challenge and checks it in `chassis.can` over SWD.
Only a match allows the 18 vectors. It compares the observer counters,
frame order, widths, DLCs and bytes, then saves the board history to MCAP.

On the Apple silicon bench with SDK 1.1.0 and adapter firmware `app v1.0.0.5`,
the SDK accepted the request and USB completed the 30-byte transfer. No send
callback arrived. CAN1 recorded zero frames and no receive errors. The helper
stopped before the vectors. The same result held after a USB reset and after
reapplying the same timing in a separate diagnostic. The helper never sets
timing. A separate test with the adapter GUI also left the board observer at
zero frames and zero receive errors over 108 seconds. This does not isolate
the cause. Repeat the reverse check on a second host or firmware version.

## Test images

Use the [SWD example](../crates/verlet-firmware/examples/h723/README.md)
with identity on the OmniCtrl. Confirm the board variant and supply first.
Use a separate DM image built from the
[USART and CAN examples](../crates/verlet-embassy/examples/h723-usart/README.md).
Combine their peripherals with the DM's clock setup and one 1 kHz control
task. Keep the example's 32-frame, 64-byte observer. Expose boot ID, test
phase, control ticks, RX counts, completed TX, mismatches and errors over
SWD. Declare bench-only SDK parameters for UART mode, baud and a fixed
CAN test case. A new run ID starts the case once. Use checked writes and
expose completion with the same ID. Default to idle after reset or timeout.
This lets every phase start from SWD even if UART or CAN is broken.

The existing CAN example uses bus monitoring. In a two-node test the
receiver must [drive the ACK bit](https://kvaser.com/knowledge-base/get-error-frames/).
Use normal mode in the bench image, with application TX disabled until
explicitly armed. Keep the passive example as it is. Check channel timing
before starting traffic. Stop on missing ACK, bus-off or a deadline. Do not
leave a transmitter retrying indefinitely.

Review and authorize the exact flash plans once for provisioning. The
examples start at the base of flash and can replace a bootloader. Check
image identity on every run. A mismatch stops the run without reflashing.
Normal runs reuse the installed images. Keep reset, halt and flash tests
in an explicit maintenance pass.

## Automatic run

Use the CLI's structured output and an isolated daemon endpoint. Keep one
owner per interface. Mark a step passed only if its independent checks agree.
The counts and rates below are initial test settings.

| Phase | Action | Acceptance |
| --- | --- | --- |
| Probe baseline | Open both boards via MEM-AP at 1 MHz. Read boot IDs and sample heartbeats. Keep an OmniCtrl recording open through the DM tests. | Distinct sessions, correct builds, nonzero boot IDs, advancing counters. Closing a DM client leaves the OmniCtrl recording live. |
| CLI and MCP | Join the OmniCtrl session from both. Watch the same signal. Apply the fixture gain from 1 to 0.5, try a stale expectation and an out-of-range value, then restore 1. | Shared samples agree at common timestamps. Only the valid changes take effect. Read back the restored value, including after a test failure if the same boot is still running. |
| Serial | At 115200 and 921600 baud, emit 100 numbered lines to a raw console. Close it, switch to the binary runtime and watch `loop.period` at 100 Hz for 30 s. | Exact line sequence, advancing ticks, no unexplained gaps or increase in overruns, noise or framing errors. Track each baud separately. |
| Task trace | At 921600, capture five seconds of task events alongside the watch. Pause the reader beyond ring retention and resume. | The control task appears, the muted link stays hidden and loss is explicit. Replay agrees with live counts. |
| CAN smoke | First send one numbered board frame to the adapter. Then send a different frame back. Use 1 Mbit/s nominal and 2 Mbit/s data. | Host RX matches board TX. The SWD observer sees the return frame. Local TX echo alone fails. |
| CAN vectors | Run the matrix below in both directions, then the observer wrap check. | Exact frame comparisons, explained losses only, replay matches capture. |
| Combined load | If concurrent access passed, run CAN at 100 frames/s per direction, serial watch at 100 Hz, both probes and recording for 60 s. | Compare sequence totals with both endpoints. Report task period, gaps, error deltas and latency relative to single-interface runs. |
| Recovery | Close and reopen each DM interface individually. Stop and replay recordings. Release all sessions even on failure. | No stale data in a fresh reader, no leaked owner, no cross-board interruption. A software close does not count as a physical unplug test. |

### CAN vectors and observer wrap

For each of standard and extended IDs, use the same numeric ID in both
widths. Use different IDs per direction. Send classic lengths 0 through 8,
then all 16 legal FD lengths with BRS off and on. This gives
`2 × (9 + 16 × 2) = 82` frames per direction. Start at 50 frames/s. Use
deterministic bytes from the run ID and ordinal. Check empty and short
frames by position within a batch. Compare frames in order, including
length, format, flags and every byte. Exclude fields the
[HAL cannot report](can-observer.md#embassy-on-an-stm32h723), such as ESI.

For adapter-to-board tests, drain the observer to establish a starting cursor
and baseline counters. Send at most 16 frames, wait for the expected count,
then drain the observer over SWD before sending the next batch. Follow
`next` while `more` is true. A [probe read](can.md#frames) copies at most
six slots with 64-byte payloads. Do not depend on continuous SWD polling.
In the other direction, compare the adapter capture against the firmware's
fixed pattern and completed-send count. Use the bus recording API for adapter
MCAP and the [observer CLI](can.md#frames-recorded-by-firmware) for SWD MCAP.

Run two separate checks with a quiet bus and no other observer readers.
Begin each with a drained cursor at the tail. Require no increase in FIFO
loss or queue drops.

1. **Slow client.** Send 40 numbered frames in four batches of ten. Drain
   one client after each batch and leave a second cursor idle. Both must
   get all 40 because the daemon shares its 8,192-event history.
2. **Slow probe.** Send 40 more while *all* clients pause observer reads.
   Stop traffic before resuming. Both cursors must see the same eight
   frames lost to `overwritten`, followed by the last 32 in order.
   Starting a fresh attachment here would hide the loss.

## Separate passes

- **Speed sweep.** Reopen between speeds. Try 400 kHz and 1 MHz on both,
  2 MHz on J-Link OB, then 4 and 10 MHz on DAPLink where supported.
  Record [reported speed](probe-rs.md#swd-clock-and-polling-rate), sustained
  samples, gaps and firmware missed ticks. Previous HID results do not
  establish the new probe's performance.
- **Maintenance.** Run the [board control checks](board-control.md#hardware-testing-backlog)
  one board at a time. Verify a new boot invalidates stale writes while the
  other board keeps streaming. At the end, optionally unplug and replug the
  adapter USB once to test both interfaces. Leave both signal cables in place.
- **Optional independent peer.** Move only the adapter end of the CAN cable
  to the OmniCtrl for a direct board-to-board check with a compatible image.
  This isolates adapter problems. It cannot observe all three endpoints at
  once. A verified silent third listener needs an additional bus connection.

Save a machine-readable result per step with pass, fail or skipped and a
reason, exact hardware and firmware versions, settings, expected and observed
counts, first mismatch, timestamps and MCAP paths. A missing mandatory
interface makes the suite incomplete. Stop traffic and report cleanup errors
before returning. Keep the reports local.
