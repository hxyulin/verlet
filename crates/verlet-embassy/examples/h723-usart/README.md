# STM32H723VG USART link

An Embassy image that serves two loop measurements through
`verlet_embassy::serve`. It builds for `thumbv7em-none-eabihf` and has not
run on a board.

| Setting | Value |
| --- | --- |
| Port | USART1, PA9 TX, PA10 RX, 3.3 V |
| Line | 921,600 baud, 8N1, no flow control |
| Receive | DMA1 channel 1 into a 256-byte ring |
| Transmit | DMA1 channel 0 |
| Clock | 64 MHz HSI, the reset default |
| Control tick | 1 kHz `Ticker` on the Embassy time driver |

The catalog has `loop.ticks` and `loop.period`, the measured microseconds
between two control ticks. Both allow `read` and `subscribe`.

Change the peripheral, the pins and the DMA channels in `src/main.rs` for
another board. The DMA buffers must sit in memory the DMA can reach. This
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
verlet watch loop.period --session "$session" --rate 100 --count 20 --jsonl
verlet detach "$session"
```
