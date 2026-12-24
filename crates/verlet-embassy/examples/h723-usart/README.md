# STM32H723VG USART link

For a bare board, start with the [DM-MC02 desktop test](DEMO.md). It combines
SWD tuning, RTT, task statistics and CAN loopback in one image.

An Embassy image that serves two loop measurements and three receive
error counts through `verlet_embassy::serve`. It builds for `thumbv7em-none-eabihf` and has not
run on a board.

| Setting | Value |
| --- | --- |
| Port | USART1, PA9 TX, PA10 RX, 3.3 V |
| Line | 921,600 baud, 8N1, no flow control |
| Receive | DMA1 channel 1 into a 256-byte ring |
| Transmit | DMA1 channel 0 |
| Clock | 64 MHz HSI, the reset default |
| Control tick | 1 kHz `Ticker` on the Embassy time driver |

The [catalog](src/signals.rs) has five `u32` signals. Each allows `read` and `subscribe`.

| ID | Value |
| --- | --- |
| `loop.ticks` | Control ticks since boot |
| `loop.period` | Measured microseconds between two control ticks |
| `telemetry.rx.overruns` | Driver overrun reports since boot |
| `telemetry.rx.framing` | Driver framing error reports since boot |
| `telemetry.rx.noise` | Driver noise error reports since boot |

## Receive error counts

`serve` sees every driver error as the same generic fault.
[`src/tap.rs`](src/tap.rs) wraps the receive half before `serve` gets it.
It forwards each read once. When the driver returns `Error::Overrun`,
`Error::Framing` or `Error::Noise`, it adds one to that counter and returns
the same error. Other errors pass through uncounted. A read dropped before
the driver returns counts nothing.

- A count is the number of failed reads. It is not a number of lost bytes.
  The driver stops at the first error flag it finds, so one failed read can
  hide a second flag.
- `Error::Overrun` covers the USART overrun flag and a full DMA ring. The
  counter cannot tell them apart.
- The wrapper reads no register, clears no flag and starts no timer.
- The link task is the only writer. An increment is a load and a store, so
  a second writer could lose a count.
- Each counter wraps to zero after 4,294,967,295. It keeps its total when
  the link task restarts and starts at zero after a reset.
- One incident can also appear in the link's own fault count. Do not add
  the two.

`src/main.rs` names the part. `src/serial.rs` links the counters to USART1.
The [declaration](../../../../docs/stm32.md#firmware-declarations) leaves the
loadable segments unchanged. List it from the release ELF without a board.

```sh
verlet --elf target/thumbv7em-none-eabihf/release/h723-usart peripherals USART1
```

## Task profile

The `profile` feature turns on the executor's trace callbacks and
`verlet_embassy::trace`. `PROFILER` then holds statistics for both tasks and
the last 1,024 scheduler events, and the host on the link can take them.

```sh
cargo build --release --locked --features profile
```

| Task | Attribute | Reported as |
| --- | --- | --- |
| `control` | `#[verlet::task(period_us = TICK_US, deadline_us = TICK_US)]` | `control`, 1,000 us period, 1,000 us deadline |
| `link` | `#[embassy_executor::task]`, muted with `PROFILER.mute` | Its raw task ID in `PROFILER`. No events |
| `main` | `#[embassy_executor::main]`, unchanged | Its raw task ID. Ends after the two spawns |

The feature adds 4,216 bytes of flash and 25,988 bytes of RAM. The control
tick queues five events per millisecond, so the ring covers 200 ms between
two requests of the host. A longer pause shows as one `Lost` event with the
count. The link task is muted because serving a request polls it, and
those polls would queue events for the next request. Without the feature
the image is byte for byte the one that `#[embassy_executor::task]` on
`control` builds, and the runtime holds no trace code.

## CAN receive

The `can` feature builds a second image, `h723-can`, from
[`src/can`](src/can/main.rs). It receives classic and CAN FD frames from
FDCAN1 and keeps the last 32 for a debug probe. It has no USART link and has
not run on a board.

```sh
cargo build --release --locked --features can --bin h723-can
```

| Setting | Value |
| --- | --- |
| Port | FDCAN1, PD0 RX, PD1 TX |
| Mode | Bus monitoring. The controller never drives the bus |
| Bit rate | 1 Mbit/s nominal, 2 Mbit/s data |
| Clock | 24 MHz crystal. Set `HSE` to the one on the board |

The [CAN observer guide](../../../../docs/can-observer.md#embassy-on-an-stm32h723)
explains the counters and what the HAL does not report.

## DM-MC02 Classic CAN bench

Use [the active image](src/can/bench.rs) only on an isolated CAN1 cable with
a Damiao USB2FDCAN set to Classic CAN at 1 Mbit/s. Power the DM-MC02 from
its own supply or USB. The SWD probe alone cannot power the transceiver.
Check the [bench wiring](../../../../docs/bench.md#wire-once) first.
The controller participates in ACK and error handling from boot. It sends
no application frames until a checked SWD write starts a run.

Build here. On the USB host, install the [Damiao helper](../../../../tools/damiao/README.md)
and set `probe` and `adapter` to the full selectors from `verlet probes` and
`verlet can adapters`. Keep the exact flashed ELF with the board.

```sh
cargo build --release --locked --features can --bin dm-mc02-can
elf=target/thumbv7em-none-eabihf/release/dm-mc02-can
verlet board flash --chip STM32H723VG --probe "$probe" --elf "$elf" --dry-run
```

This replaces code at the boot address. Back up every affected sector,
review the plan and replace `--dry-run` with `--yes` once to provision the board.
The [runner](bench.py) uses Python 3 and Verlet on the USB host. It verifies
the image, waits for receiver readiness, requests one run, checks the board's
send count and matches the live frames against the pattern and MCAP replay.
It closes its session on exit. Use a new output path for each run.

```sh
python3 bench.py --elf "$elf" --probe "$probe" --adapter "$adapter" --output challenge.mcap
# After the challenge passes, check both ID widths and all classic lengths.
python3 bench.py --elf "$elf" --probe "$probe" --adapter "$adapter" --output sweep.mcap --sweep
```

Each run starts with standard ID `0x5a1`, ASCII `VLT1` and a little-endian
32-bit run ID. The sweep adds 18 frames at least 20 ms apart. It uses
the same numeric ID, standard then extended, lengths 0 through 8 each.
For zero-based sweep index `i`, take the run ID followed by `VLT1`, XOR
the first byte with `i`, then truncate to the requested length.

| SWD field | Meaning |
| --- | --- |
| `bench.run_id` | Write a larger whole number from 1 through 16,777,215. A checked write confirms the parameter change. Check completion separately. |
| `bench.sweep` | Write 1 before the run to append the sweep. The board samples the setting once at the start. The runner restores 0. |
| `bench.ticks`, `bench.active` | 1 kHz heartbeat and whether a run is in progress |
| `bench.tx`, `bench.completed` | Controller-confirmed frame count and last completed run ID |
| `bench.failed`, `bench.rejected` | Last failed run ID and count of fractional, stale or busy requests |

A failed send stops the run. Automatic retransmission and bus-off recovery
are disabled. The board requests cancellation if a transmission is still
pending after 10 ms. The receiver retains the same `chassis.can` history
as the passive image.

### Adapter to board

The experimental reverse test uses a fresh run ID and sends the challenge
on `0x5A2` from the adapter. It verifies delivery through the board's SWD
observer. With `--sweep` the remaining 18 frames require a matching challenge.
The output is an observer MCAP. Use ordinary replay for this file.

```sh
python3 bench.py --elf "$elf" --probe "$probe" --adapter "$adapter" --reverse --sweep --output board-rx.mcap
verlet replay board-rx.mcap --instant --jsonl
```

The [first hardware run](../../../../docs/bench.md#first-extension) stopped
before the sweep because the board received no challenge.

## Host test

The receive wrapper and the CAN adapter run on the host against scripted results.

```sh
cargo test -p verlet-embassy --test tap
cargo test -p verlet-embassy --test can
```

Change the peripheral, the pins and the DMA channels in `src/main.rs` and `src/serial.rs` for
another board. Rename the instance in `peripherals!` with them, and the part
in `chip!` for another chip. The DMA buffers must sit in memory the DMA can reach. This
image links all RAM into AXI SRAM, so they do. A board that enables the
data cache needs them in a non-cacheable region.

Build from this directory with the repository toolchain and the
`thumbv7em-none-eabihf` target installed.

```sh
cargo build --release --locked
```

The vector table starts at `0x08000000`. The image has no bootloader
offset. Flashing it over a resident bootloader would replace the bootloader.

Use a matching build of the [Verlet CLI](../../../../docs/guide.md#connect-over-serial).
Replace the port name with your adapter.

```sh
session=$(verlet attach --serial /dev/ttyUSB0 --baud 921600 --target h723)
verlet capabilities --session "$session" --check
verlet read loop.ticks --session "$session" --json
verlet read telemetry.rx.overruns --session "$session" --json
verlet watch loop.period --session "$session" --rate 100 --count 20 --jsonl
verlet detach "$session"
```
