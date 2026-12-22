# verlet-embassy

An Embassy task that serves the
[`verlet-firmware`](../verlet-firmware) runtime over a USART. A host on the
cable lists the typed catalog, reads values and subscribes to them, with no
ELF and no probe. This version is read-only.

With its `trace` feature it also [profiles Embassy tasks](#task-profiling).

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

## Task profiling

Enable `trace` on both crates to observe existing tasks by ID using
`embassy-executor` 0.10's callbacks. The profiler measures queue latency,
poll duration and response time. Add `macros` to name selected tasks and
count missed deadlines. Use a path to this checkout until these features
are published.

```toml
embassy-executor = { version = "0.10.0", features = ["trace"] }
verlet-embassy = { path = "../verlet/crates/verlet-embassy", features = ["macros", "trace"] }
```

```rust
use verlet_embassy as verlet;

// Once per image: the storage and the executor hooks.
verlet::profiler!(static PROFILER: tasks = 8, events = 256);

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(Default::default());
    verlet::trace::start_clock(); // The time driver runs from here on.
    spawner.spawn(control().unwrap());
    spawner.spawn(link().unwrap());
}

// Named, with a period and a deadline.
#[verlet::task(period_us = 1_000, deadline_us = 1_000)]
async fn control() -> ! { /* ... */ }

// Unchanged. Recorded under its raw task ID.
#[embassy_executor::task]
async fn link() -> ! { /* ... */ }
```

Read it from any task or from a debugger:

```rust
for task in PROFILER.tasks() {
    let name = task.label.map_or("?", |label| label.name);
    // task.poll_elapsed.max_us, task.response.max_us, task.deadline_misses
}
while let Some(event) = PROFILER.pop_event() { /* verlet_trace::Event */ }
```

| Item | Use |
| --- | --- |
| `profiler!` | Defines the static `Profiler` and the eight link symbols. Once per image |
| `trace::start_clock` | Allows timestamps. Before it, events carry time 0 and polls are counted, not timed |
| `#[verlet::task]` | `#[embassy_executor::task]` plus `name`, `period_us`, `deadline_us`. Takes `pool_size` |
| `Profiler::tasks`, `task`, `find` | `TaskStats` copies: state, counts, five `Timing`s, deadline misses, optional `Label` |
| `TaskStats::info` | The label as a `verlet_trace::TaskInfo` |
| `Profiler::pop_event`, `drain_events` | The event ring, oldest first, as `verlet_trace::Event` |
| `Profiler::counters` | Events overwritten, tasks without a table slot, polls nested too deep to time |
| `Profiler::record`, `label` | Feed a profiler by hand, for a host test or another executor |

- **Elapsed is not CPU time.** `poll_elapsed` is wall time from poll begin
  to poll end, interrupts included. `poll_exclusive` subtracts the polls of
  preempting executors. Interrupt handlers that poll no task stay in both,
  so `poll_exclusive` is an upper bound on CPU time.
- **A deadline is per poll.** `deadline_us` bounds the time from a wake to
  the end of the poll that serves it. `period_us` is reported and not
  enforced. Compare it with `wake_interval`.
- **Loss is explicit.** A full ring overwrites its oldest event. The next
  read starts with one `Kind::Lost(count)`. Statistics do not use the ring
  and lose nothing.
- **Task IDs are raw.** An ID is the address of the task's storage and is
  reused after the task ends. A label belongs to one lifetime.
- Every hook takes one critical section, reads the clock and scans the task
  table. Wakes from interrupts and from a second executor are safe.
- Without `trace`, `#[verlet::task]` expands to `#[embassy_executor::task]`
  on the unchanged function.

The `trace` module documentation defines each duration.

## Costs

| What | Size | How |
| --- | ---: | --- |
| Transmit copy | 259 B | One frame and a delimiter, inside the task |
| Receive copy | 64 B | Inside the task |
| `examples/h723-usart`, flash | 26,192 B | Vector table through the load image of `.data`, including alignment, LTO, `opt-level = "s"` |
| `examples/h723-usart`, RAM | 5,512 B | `.data` and `.bss`, with a `Runtime<4, 1024>` and both tasks |
| Its three receive error counters | 496 B flash, 36 B RAM | Included above. Mirrors, catalog rows and the wrapper |
| `examples/h723-usart --features profile`, flash | +2,088 B | 28,280 B in all. The hooks and one label |
| `examples/h723-usart --features profile`, RAM | +7,476 B | 12,988 B in all. A `Profiler<4, 256>` in `.bss` |
| One profiled task | 192 B RAM | A row of the statistics table, on `thumbv7em` |
| One captured event | 24 B RAM | A slot of the event ring |
| The profiler's fixed part | 560 B RAM | Eight open polls and the counters |

The `macros` feature alone leaves the image of `examples/h723-usart`
byte for byte as it was. The time a hook takes has not been measured.

Nothing here has run on hardware.
