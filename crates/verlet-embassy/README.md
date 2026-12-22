# verlet-embassy

An Embassy task that serves the
[`verlet-firmware`](../verlet-firmware) runtime over a USART. A host on the
cable lists the typed catalog, reads values and subscribes to them, with no
ELF and no probe. This version is read-only.

The crate is `no_std`, allocates nothing and has no `unsafe` code. It needs
`embedded-io-async` 0.7 `Read` and `Write`, `embassy-sync` 0.8 and an
`embassy-time` 0.5 driver. `RingBufferedUartRx`, `UartTx` and `BufferedUart`
of `embassy-stm32` 0.6 fit.

```rust
use embassy_stm32::{mode::Async, usart::{RingBufferedUartRx, UartTx}};
use verlet_embassy::{Notify, now_us, serve};
use verlet_firmware::runtime::{Config, FramedPort, Link, Runtime, Sampler};

verlet_firmware::expose! {
    static CATALOG;
    "loop.ticks": [read, subscribe];
}

static NOTIFY: Notify = Notify::new();

fn wake() {
    NOTIFY.signal();
}

// At startup, in static storage:
//   Runtime::<4, 1024>::new(&CATALOG, Config {
//       tick_us: 1_000,
//       link: Link::serial(921_600),
//       wake: Some(wake),
//       ..Config::DEFAULT
//   })
// then `split()` it and give `FramedPort::new(port)` to the link task.

#[embassy_executor::task]
async fn link(
    mut port: FramedPort<'static>,
    mut rx: RingBufferedUartRx<'static>,
    mut tx: UartTx<'static, Async>,
) -> ! {
    serve(&mut port, &mut rx, &mut tx, &NOTIFY).await
}

// The control tick, as its last step:
//   sampler.sample(now_us());
```

[`examples/h723-usart`](examples/h723-usart) is a complete STM32H723 image.
It also counts the overrun, framing and noise errors its USART driver
returns, which `serve` sees only as generic faults.
The crate documentation covers partial writes, backpressure, errors, lease
expiry and cancellation.

```sh
cargo doc -p verlet-embassy --open
cargo test -p verlet-embassy
```

## Costs

| What | Size | How |
| --- | ---: | --- |
| Transmit copy | 259 B | One frame and a delimiter, inside the task |
| Receive copy | 64 B | Inside the task |
| `examples/h723-usart`, flash | 26,192 B | Vector table through the load image of `.data`, including alignment, LTO, `opt-level = "s"` |
| `examples/h723-usart`, RAM | 5,512 B | `.data` and `.bss`, with a `Runtime<4, 1024>` and both tasks |
| Its three receive error counters | 496 B flash, 36 B RAM | Included above. Mirrors, catalog rows and the wrapper |

Nothing here has run on hardware.
